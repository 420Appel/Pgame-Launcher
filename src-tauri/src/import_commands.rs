//! Tauri commands of the import: queue, actions, dragging, archive management and settings. The
//! real work lives in plain functions (testable without a GUI); the commands are thin wrappers.
//!
//! Mutex order: `library` -> `import.queue` (never the reverse), see `ImportState`.

use crate::commands::{
    AppState, SharedState, blocking, lock, missing_library_error, no_library, now_ts, open_error_of,
};
use crate::fsops::{extended, is_within};
use crate::i18n::tr;
use crate::import::archive_clean::{self, ArchiveEntry, CleanReport};
use crate::import::folder_scan::{MAX_DEPTH, is_under, norm, scan_with_skips};
use crate::import::place::recover_placing;
use crate::import::queue::{
    ActionKind, AttentionReason, ImportJob, JobState, PartStamp, Queue, UserAction,
    allowed_actions, recover_transient,
};
use crate::import::staging::remove_staging;
use crate::import::watch::HeldGroup;
use crate::import::{import_dir, import_enabled, set_import_enabled};
use crate::journal::new_run_id;
use crate::launch::open_folder;
use crate::library::Layout;
use crate::organizer::archives::{is_main_volume, split_archive_name};
use crate::settings::{self, Settings};
use crate::sevenzip::{self, SevenZipInfo};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};

/// Pause reason while importing is not enabled for the library.
pub fn pause_disabled() -> String {
    tr("imp.paused_disabled", &[])
}

/// Message when the library or locking must not be switched during an import.
pub fn wait_for_import() -> String {
    tr("org.import_busy", &[])
}

fn not_writable() -> String {
    tr("imp.not_writable", &[])
}

// ---------------------------------------------------------------------------------------------
// Payloads

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    #[serde(flatten)]
    pub job: ImportJob,
    pub actions: Vec<ActionKind>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportStatus {
    pub paused_reason: Option<String>,
    /// Importing is explicitly enabled for the current library.
    pub enabled: bool,
    pub seven_zip: Option<SevenZipInfo>,
    pub seven_zip_error: Option<String>,
    pub inbox: Option<PathBuf>,
    pub busy: bool,
    /// Groups in the inbox that are not finished yet (downloading, part missing).
    pub held: Vec<HeldGroup>,
    /// Non-fatal warning from the last settings change (e.g. autostart failed).
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSettings {
    pub auto_delete_archives: bool,
    pub archive_days: u32,
    /// Move dragged or chosen archives to the archive after a successful import.
    #[serde(default = "default_true")]
    pub move_dropped_archives: bool,
    pub autostart: bool,
    pub seven_zip_path: Option<PathBuf>,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ProgressPayload<'a> {
    job_id: &'a str,
    state: JobState,
    percent: Option<u8>,
}

pub fn emit_queue(app: &AppHandle, state: &AppState) {
    let _ = app.emit("import-queue", queue_views(state));
}

pub fn emit_progress(app: &AppHandle, job_id: &str, state: JobState, percent: Option<u8>) {
    let _ = app.emit(
        "import-progress",
        ProgressPayload {
            job_id,
            state,
            percent,
        },
    );
}

pub fn emit_library_changed(app: &AppHandle) {
    let _ = app.emit("library-changed", ());
}

// ---------------------------------------------------------------------------------------------
// Library and queue under one roof

/// What the import needs to know about the library (fetched briefly under the library lock).
#[derive(Debug, Clone)]
pub struct LibInfo {
    pub root: PathBuf,
    pub layout: Layout,
    pub read_only: bool,
    /// Importing is explicitly enabled for this library (off by default).
    pub enabled: bool,
}

impl LibInfo {
    /// Only an organized, writable library may be touched by the import.
    pub fn writable(&self) -> bool {
        self.layout == Layout::Organized && !self.read_only
    }

    pub fn inbox(&self) -> PathBuf {
        self.root.join("inbox")
    }
}

pub fn lib_info(state: &AppState) -> Option<LibInfo> {
    let guard = lock(state).ok()?;
    guard.as_ref().map(|l| LibInfo {
        root: l.root().to_path_buf(),
        layout: l.layout(),
        read_only: l.read_only(),
        enabled: import_enabled(l.root()),
    })
}

pub fn lock_queue(state: &AppState) -> MutexGuard<'_, Queue> {
    state.import.queue.lock().unwrap_or_else(|poisoned| {
        eprintln!("waarschuwing: wachtrij-lock was vergiftigd, hersteld");
        poisoned.into_inner()
    })
}

fn queue_error_text(lib: &Path, e: &std::io::Error) -> String {
    let path = import_dir(lib).join("queue.json");
    if e.kind() == std::io::ErrorKind::InvalidData {
        tr(
            "imp.queue_damaged",
            &[("path", &path.display().to_string())],
        )
    } else {
        tr(
            "imp.queue_unreadable",
            &[
                ("path", &path.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    }
}

/// Loads and recovers the queue for this library (once per library). An unreadable `queue.json`
/// sets `queue_error` and is never overwritten.
fn ensure_loaded(state: &AppState, info: &LibInfo, q: &mut Queue) -> Result<(), String> {
    let mut loaded = state
        .import
        .loaded_for
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let want = (info.root.clone(), info.writable());
    if loaded.as_ref() == Some(&want) {
        return Ok(());
    }
    let mut error = state
        .import
        .queue_error
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let mut fresh = match Queue::load(&info.root) {
        Ok(q) => q,
        Err(e) => {
            let msg = queue_error_text(&info.root, &e);
            *error = Some(msg.clone());
            *q = Queue::default();
            *loaded = None;
            return Err(msg);
        }
    };
    *error = None;
    if info.writable() {
        let now = now_ts();
        let before = fresh.jobs.clone();
        // The job the worker is currently processing is never recovered: its staging is in use.
        let current = state
            .import
            .current_job
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let running: Option<(usize, ImportJob)> = current.as_ref().and_then(|id| {
            let pos = fresh.jobs.iter().position(|j| &j.id == id)?;
            Some((pos, fresh.jobs.remove(pos)))
        });
        let mut warnings = recover_transient(&info.root, &mut fresh, now);
        for j in fresh
            .jobs
            .iter_mut()
            .filter(|j| j.state == JobState::Placing)
        {
            if let Err(detail) = recover_placing(&info.root, j, now) {
                warnings.push(format!("{detail} ({})", j.id));
                j.state = JobState::Attention;
                j.attention = Some(AttentionReason::Failed { detail });
                j.progress = None;
                j.updated_at = now;
            }
        }
        fresh.prune(now);
        if let Some((pos, mut job)) = running {
            // Same library: the live in-memory state is more current than disk.
            if loaded.as_ref().is_some_and(|(r, _)| *r == info.root)
                && let Some(live) = q.jobs.iter().find(|j| j.id == job.id)
            {
                job = live.clone();
            }
            fresh.jobs.insert(pos.min(fresh.jobs.len()), job);
        }
        for w in &warnings {
            eprintln!("import-herstel: {w}");
        }
        // An unchanged (e.g. new, empty) queue is not written out: a library where importing was
        // never enabled thus gets no `queue.json`.
        if fresh.jobs != before
            && let Err(e) = fresh.save(&info.root)
        {
            eprintln!("import-herstel: wachtrij opslaan mislukt: {e}");
        }
    }
    *q = fresh;
    *loaded = Some(want);
    Ok(())
}

/// Only access to the queue: fetches the library (briefly), takes the queue lock, loads/recovers if
/// needed, and runs `f`. If the queue is unreadable, `f` is not run.
pub fn with_queue<T>(
    state: &AppState,
    f: impl FnOnce(&LibInfo, &mut Queue) -> T,
) -> Result<T, String> {
    let info =
        lib_info(state).ok_or_else(|| missing_library_error(open_error_of(state).as_deref()))?;
    let mut q = lock_queue(state);
    ensure_loaded(state, &info, &mut q)?;
    Ok(f(&info, &mut q))
}

/// Saves the queue (only for a writable, organized library).
pub fn persist_queue(info: &LibInfo, q: &Queue) {
    if !info.writable() {
        return;
    }
    if let Err(e) = q.save(&info.root) {
        eprintln!("import: wachtrij opslaan mislukt: {e}");
    }
}

pub fn queue_views(state: &AppState) -> Vec<JobView> {
    lock_queue(state)
        .jobs
        .iter()
        .map(|j| JobView {
            actions: allowed_actions(j),
            job: j.clone(),
        })
        .collect()
}

/// New unique job id (collision with an existing id: try again 1 ms later).
pub fn unique_job_id(q: &Queue) -> String {
    loop {
        let id = new_run_id(chrono::Local::now());
        if !q.jobs.iter().any(|j| j.id == id) {
            return id;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

// ---------------------------------------------------------------------------------------------
// Pure helper functions

/// Why the worker is not working now (`None` = it may run).
pub fn pause_reason(
    has_lib: bool,
    layout: Layout,
    read_only: bool,
    import_enabled: bool,
    seven_zip_error: Option<&str>,
    organizer_busy: bool,
    queue_error: Option<&str>,
) -> Option<String> {
    if !has_lib {
        return Some(no_library());
    }
    if layout == Layout::Legacy {
        return Some(tr("imp.organize_first", &[]));
    }
    if read_only {
        return Some(tr("imp.read_only", &[]));
    }
    if !import_enabled {
        return Some(pause_disabled());
    }
    if let Some(e) = seven_zip_error {
        return Some(tr("imp.sevenzip_missing", &[("error", e)]));
    }
    if organizer_busy {
        return Some(tr("imp.organizer_busy", &[]));
    }
    queue_error.map(str::to_string)
}

/// Groups dragged files into archive sets: (parts with the main volume first, `external`). Files
/// that are not archives are ignored; a set inside `<lib>\inbox` is not external.
pub fn classify_drop(lib: &Path, paths: &[PathBuf]) -> Vec<(Vec<PathBuf>, bool)> {
    let inbox = lib.join("inbox");
    // (folder, stem) in lowercase -> (chain, path)
    type Group = ((String, String), Vec<(String, PathBuf)>);
    let mut groups: Vec<Group> = Vec::new();
    for p in paths {
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some((stem, chain)) = split_archive_name(&name) else {
            continue;
        };
        let dir = p
            .parent()
            .map(|d| d.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let key = (dir, stem.to_lowercase());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, parts)) => {
                if !parts.iter().any(|(_, existing)| existing == p) {
                    parts.push((chain, p.clone()));
                }
            }
            None => groups.push((key, vec![(chain, p.clone())])),
        }
    }
    groups
        .into_iter()
        .map(|(_, mut parts)| {
            parts.sort_by_key(|(chain, p)| {
                (!is_main_volume(chain), chain.to_lowercase(), p.clone())
            });
            let files: Vec<PathBuf> = parts.into_iter().map(|(_, p)| p).collect();
            let external = !is_within(&files[0], &inbox);
            (files, external)
        })
        .collect()
}

/// (size, mtime in seconds), in the same way as the inbox watcher.
fn stamp_of(p: &Path) -> Option<PartStamp> {
    let m = std::fs::metadata(extended(p)).ok()?;
    if !m.is_file() {
        return None;
    }
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some(PartStamp {
        path: p.to_path_buf(),
        size: m.len(),
        mtime,
    })
}

/// Short reason for the "Attention needed" notification.
pub fn attention_short(r: &AttentionReason) -> String {
    use AttentionReason as R;
    match r {
        R::NoSpace { .. } => tr("att_short.no_space", &[]),
        R::PasswordRequired => tr("att_short.password_required", &[]),
        R::WrongPassword => tr("att_short.wrong_password", &[]),
        R::Corrupt { .. } => tr("att_short.corrupt", &[]),
        R::MissingVolume { .. } => tr("att_short.missing_volume", &[]),
        R::NotAnArchive => tr("att_short.not_archive", &[]),
        R::NotAGame { .. } => tr("att_short.not_game", &[]),
        R::Unclear { .. } => tr("att_short.unclear", &[]),
        R::AmbiguousGame { .. } => tr("att_short.ambiguous", &[]),
        R::SameVersion { .. } => tr("att_short.same_version", &[]),
        R::UnknownVersion { .. } => tr("att_short.unknown_version", &[]),
        R::CorruptManifest { .. } => tr("att_short.corrupt_manifest", &[]),
        R::SourceChanged => tr("att_short.source_changed", &[]),
        R::PlaceFailed { .. } => tr("att_short.place_failed", &[]),
        R::ArchiveMoveFailed { .. } => tr("att_short.archive_move_failed", &[]),
        R::SevenZip { .. } => tr("att_short.sevenzip", &[]),
        R::Failed { .. } => tr("att_short.failed", &[]),
    }
}

// ---------------------------------------------------------------------------------------------
// Logic behind the commands

pub fn build_status(state: &AppState) -> ImportStatus {
    let (seven_zip, seven_zip_error) = match &*state
        .import
        .seven_zip
        .lock()
        .unwrap_or_else(|p| p.into_inner())
    {
        Ok(i) => (Some(i.clone()), None),
        Err(e) => (None, Some(e.clone())),
    };
    let info = lib_info(state);
    let wanted_autostart = settings::load(&state.settings_dir).autostart;
    ImportStatus {
        enabled: info.as_ref().is_some_and(|i| i.enabled),
        paused_reason: state
            .import
            .paused_reason
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone(),
        seven_zip,
        seven_zip_error,
        inbox: info
            .filter(|i| i.layout == Layout::Organized)
            .map(|i| i.inbox()),
        busy: state.import.busy.load(Ordering::SeqCst),
        held: state
            .import
            .held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone(),
        warning: crate::background::autostart_notice(wanted_autostart),
    }
}

/// Turns importing for the current library on or off (flag file in the library). Turning on is only
/// possible for an organized, writable library.
pub fn do_set_enabled(state: &AppState, on: bool) -> Result<(), String> {
    with_locked_writable_lib(state, |root| {
        set_import_enabled(root, on)
            .map_err(|e| tr("imp.save_setting_failed", &[("error", &e.to_string())]))
    })?;
    state.import.wake();
    Ok(())
}

/// Refuses a library switch while the import is busy.
pub fn ensure_import_idle(state: &AppState) -> Result<(), String> {
    let q = lock_queue(state);
    let running = state
        .import
        .current_job
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_some();
    drop(q);
    if running || state.import.busy.load(Ordering::SeqCst) {
        return Err(wait_for_import());
    }
    Ok(())
}

/// Applies a user action; `Skip` also cleans up the staging.
pub fn do_action(state: &AppState, job_id: &str, action: UserAction) -> Result<(), String> {
    let is_skip = matches!(action, UserAction::Skip);
    let root = with_queue(state, |info, q| -> Result<PathBuf, String> {
        if !info.writable() {
            return Err(not_writable());
        }
        if let Some(password) = q.apply_action(job_id, action, now_ts())? {
            state
                .import
                .passwords
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(job_id.to_string(), password);
        }
        persist_queue(info, q);
        Ok(info.root.clone())
    })??;
    if is_skip && let Err(e) = remove_staging(&root, job_id) {
        eprintln!("import: staging van {job_id} niet opgeruimd: {e}");
    }
    state.import.wake();
    Ok(())
}

/// Queues sets as when dragging: external; only loose files (`move_after`) go to the archive
/// afterwards. Returns (new, already known).
fn enqueue_sets(
    info: &LibInfo,
    q: &mut Queue,
    sets: Vec<(Vec<PathBuf>, bool)>,
    move_after: bool,
) -> (usize, usize, Vec<String>) {
    let before = q.jobs.clone();
    let (mut added, mut already) = (0, 0);
    let mut unreadable = Vec::new();
    for (parts, external) in sets {
        let Some(stamps) = parts
            .iter()
            .map(|p| stamp_of(p))
            .collect::<Option<Vec<_>>>()
        else {
            let name = parts
                .first()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            unreadable.push(tr("imp.unreadable", &[("name", &name)]));
            continue;
        };
        let id = unique_job_id(q);
        if q.enqueue(stamps, external, id.clone(), now_ts()).is_some() {
            if external
                && move_after
                && let Some(j) = q.get_mut(&id)
            {
                j.move_after = true;
            }
            added += 1;
        } else {
            already += 1;
        }
    }
    if q.jobs != before {
        persist_queue(info, q);
    }
    (added, already, unreadable)
}

fn add_files(info: &LibInfo, q: &mut Queue, paths: Vec<PathBuf>) -> (usize, usize, Vec<String>) {
    let (files, bad): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| stamp_of(p).is_some());
    let (added, already, mut skipped) =
        enqueue_sets(info, q, classify_drop(&info.root, &files), true);
    for p in bad {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
        if let Some(name) = name.filter(|n| split_archive_name(n).is_some()) {
            skipped.push(tr("imp.unreadable", &[("name", &name)]));
        }
    }
    (added, already, skipped)
}

/// Queues dragged archives; returns the number of new jobs.
pub fn do_add_paths(state: &AppState, paths: Vec<String>) -> Result<usize, String> {
    with_queue(state, |info, q| {
        if !info.writable() {
            return Err(not_writable());
        }
        Ok(add_files(info, q, paths.into_iter().map(PathBuf::from).collect()).0)
    })?
}

/// Outcome of "Import folder" and of dragging.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderImportReport {
    pub queued: usize,
    pub already: usize,
    /// Names of sets with a missing part or a partial download.
    pub incomplete: Vec<String>,
    /// Importing is off for this library: the sets wait until it is enabled.
    pub import_disabled: bool,
    /// Archives that could not be used ("online-only/link: name", "unreadable: name").
    pub skipped: Vec<String>,
    /// The chosen folder was the library's inbox; it is already watched.
    pub is_inbox: bool,
    /// Dragged zips that contain the official MTool: they do not go to the import but are installed
    /// (after confirmation) with `mtool_install`.
    pub mtool_packages: Vec<String>,
    /// Same for the official Locale Emulator zip (`locale_emu_install`).
    pub le_packages: Vec<String>,
}

/// Which tool a zip is (only the official zips count).
enum ToolZip {
    MTool,
    LocaleEmu,
}

fn classify_tool_zip(ex: &dyn sevenzip::Extractor, f: &Path) -> Option<ToolZip> {
    if !f.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        return None;
    }
    let l = ex.list(f, None).ok()?;
    let paths: Vec<String> = l.entries.into_iter().map(|e| e.path).collect();
    if crate::mtool::is_mtool_package(&paths) {
        Some(ToolZip::MTool)
    } else if crate::locale_emu::is_le_package(&paths) {
        Some(ToolZip::LocaleEmu)
    } else {
        None
    }
}

/// Picks official MTool and Locale Emulator zips out of the dragged files (only `.zip`, listed via
/// 7-Zip). Returns (remaining files, MTool zips, LE zips); a zip that cannot be read just stays.
fn split_tool_packages(
    ex: &dyn sevenzip::Extractor,
    files: Vec<PathBuf>,
) -> (Vec<PathBuf>, Vec<String>, Vec<String>) {
    let mut rest = Vec::new();
    let mut mtool = Vec::new();
    let mut le = Vec::new();
    for f in files {
        match classify_tool_zip(ex, &f) {
            Some(ToolZip::MTool) => mtool.push(f.to_string_lossy().into_owned()),
            Some(ToolZip::LocaleEmu) => le.push(f.to_string_lossy().into_owned()),
            None => rest.push(f),
        }
    }
    (rest, mtool, le)
}

type ArchiveSets = Vec<(Vec<PathBuf>, bool)>;

/// Like `split_tool_packages`, for the archive sets from a dragged folder: only single-file sets
/// can be a tool zip.
fn split_tool_sets(
    ex: &dyn sevenzip::Extractor,
    sets: ArchiveSets,
) -> (ArchiveSets, Vec<String>, Vec<String>) {
    let mut rest = Vec::new();
    let mut mtool = Vec::new();
    let mut le = Vec::new();
    for (parts, external) in sets {
        if parts.len() == 1 {
            let (r, m, l) = split_tool_packages(ex, parts);
            if m.is_empty() && l.is_empty() {
                rest.push((r, external));
            } else {
                mtool.extend(m);
                le.extend(l);
            }
        } else {
            rest.push((parts, external));
        }
    }
    (rest, mtool, le)
}

/// Path of the found 7-Zip, if present.
pub fn seven_zip_exe(state: &AppState) -> Option<PathBuf> {
    state
        .import
        .seven_zip
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .ok()
        .map(|i| i.exe.clone())
}

/// The parent folder for a tool: the managed folder (`None`) or a user-chosen and checked folder.
fn resolve_tools_dir(state: &AppState, target_dir: Option<&str>) -> Result<PathBuf, String> {
    match target_dir {
        None => crate::mtool::managed_tools_dir().ok_or_else(|| tr("mtool.invalid", &[])),
        Some(t) => {
            let library = settings::load(&state.settings_dir).library_path;
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(Path::to_path_buf));
            let portable_tools = crate::paths::current()
                .filter(|r| r.portable)
                .map(|r| r.tools_dir.clone());
            crate::mtool::validate_target(
                Path::new(t.trim()),
                &crate::mtool::TargetRules {
                    library: library.as_deref(),
                    exe_dir: exe_dir.as_deref(),
                    portable_tools: portable_tools.as_deref(),
                },
            )
        }
    }
}

/// Installs or updates MTool from its zip and saves the folder in the settings. `target_dir` is the
/// parent folder (MTool goes in `<folder>\MTool`); `None` is the managed folder.
pub fn do_mtool_install(
    state: &AppState,
    zip: &str,
    target_dir: Option<&str>,
) -> Result<String, String> {
    let exe = seven_zip_exe(state).ok_or_else(|| tr("mtool.no_seven_zip", &[]))?;
    let tools = resolve_tools_dir(state, target_dir)?;
    let ex = sevenzip::SevenZipCli { exe };
    let dir = crate::mtool::install_from_zip(&ex, Path::new(zip), &tools)?;
    let text = dir.to_string_lossy().into_owned();
    crate::commands::update_settings(state, |s| s.mtool_path = Some(text.clone()))
        .map_err(|e| e.to_string())?;
    Ok(text)
}

/// Installs or updates Locale Emulator from its zip and saves the folder with `LEProc.exe` in the
/// settings. `target_dir` is the parent folder (LE goes in `<folder>\LocaleEmulator`).
pub fn do_locale_emu_install(
    state: &AppState,
    zip: &str,
    target_dir: Option<&str>,
) -> Result<String, String> {
    let exe = seven_zip_exe(state).ok_or_else(|| tr("mtool.no_seven_zip", &[]))?;
    let tools = resolve_tools_dir(state, target_dir)?;
    let ex = sevenzip::SevenZipCli { exe };
    let dir = crate::locale_emu::install_from_zip(&ex, Path::new(zip), &tools)?;
    let text = dir.to_string_lossy().into_owned();
    crate::commands::update_settings(state, |s| s.locale_emu_path = Some(text.clone()))
        .map_err(|e| e.to_string())?;
    Ok(text)
}

/// Refuses folders the import has no business in (the library itself and its internal folders).
fn check_folder(lib: &Path, folder: &Path) -> Result<(), String> {
    if norm(folder) == norm(lib) {
        return Err(tr("imp.not_library_root", &[]));
    }
    for (sub, what) in [
        ("common", tr("imp.what_common", &[])),
        ("archive", tr("imp.what_archive", &[])),
        ("staging", tr("imp.what_staging", &[])),
        (".launcher", tr("imp.what_launcher", &[])),
    ] {
        if is_under(folder, &lib.join(sub)) {
            return Err(tr("imp.folder_belongs_to", &[("what", &what)]));
        }
    }
    Ok(())
}

/// Imports all folders and files from a drag action or folder choice. Folders are searched
/// recursively; everything is external and is never moved or deleted.
pub fn do_add_dropped(state: &AppState, paths: Vec<String>) -> Result<FolderImportReport, String> {
    // MTool and LE zips first, even before the library check: installing does not need a writable
    // library.
    let mut mtool = Vec::new();
    let mut le = Vec::new();
    let mut paths = paths;
    if let Some(exe) = seven_zip_exe(state) {
        let (files, dirs): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .into_iter()
            .map(PathBuf::from)
            .partition(|p| !std::fs::metadata(extended(p)).is_ok_and(|m| m.is_dir()));
        let (rest, found_mtool, found_le) =
            split_tool_packages(&sevenzip::SevenZipCli { exe }, files);
        mtool = found_mtool;
        le = found_le;
        paths = rest
            .into_iter()
            .chain(dirs)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
    }
    if paths.is_empty() && !(mtool.is_empty() && le.is_empty()) {
        return Ok(FolderImportReport {
            mtool_packages: mtool,
            le_packages: le,
            ..Default::default()
        });
    }
    let mut report = add_dropped_inner(state, paths)?;
    // Zips from dragged folders (found by `add_dropped_inner`) are added.
    mtool.append(&mut report.mtool_packages);
    report.mtool_packages = mtool;
    le.append(&mut report.le_packages);
    report.le_packages = le;
    Ok(report)
}

fn add_dropped_inner(state: &AppState, paths: Vec<String>) -> Result<FolderImportReport, String> {
    let info =
        lib_info(state).ok_or_else(|| missing_library_error(open_error_of(state).as_deref()))?;
    if !info.writable() {
        return Err(not_writable());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut sets: Vec<(Vec<PathBuf>, bool)> = Vec::new();
    let mut report = FolderImportReport {
        import_disabled: !info.enabled,
        ..Default::default()
    };
    let inbox = info.inbox();
    let mut dirs = Vec::new();
    for p in paths.into_iter().map(PathBuf::from) {
        if std::fs::metadata(extended(&p)).is_ok_and(|m| m.is_dir()) {
            check_folder(&info.root, &p)?;
            dirs.push(p);
        } else {
            files.push(p);
        }
    }
    for dir in dirs {
        if norm(&dir) == norm(&inbox) {
            report.is_inbox = true;
            continue;
        }
        // If the chosen folder contains the library, we skip its own folders.
        let skip: Vec<PathBuf> = if is_under(&info.root, &dir) {
            ["common", "archive", "inbox", "staging", ".launcher"]
                .iter()
                .map(|d| info.root.join(d))
                .collect()
        } else {
            Vec::new()
        };
        let scan = scan_with_skips(&dir, MAX_DEPTH, &skip)
            .map_err(|e| tr("imp.read_folder_failed", &[("error", &e.to_string())]))?;
        report.incomplete.extend(scan.incomplete);
        report.skipped.extend(scan.skipped);
        sets.extend(scan.sets.into_iter().map(|s| (s, true)));
    }
    report.incomplete.sort();
    report.incomplete.dedup();
    // An MTool or LE zip in a dragged folder is not a game: never in the queue.
    if let Some(exe) = seven_zip_exe(state) {
        let (rest, found_mtool, found_le) = split_tool_sets(&sevenzip::SevenZipCli { exe }, sets);
        sets = rest;
        report.mtool_packages = found_mtool;
        report.le_packages = found_le;
    }
    let (queued, already, unreadable) = with_queue(state, |info, q| {
        let (a1, k1, mut u1) = enqueue_sets(info, q, sets, false);
        let (a2, k2, u2) = add_files(info, q, files);
        u1.extend(u2);
        (a1 + a2, k1 + k2, u1)
    })?;
    report.queued = queued;
    report.already = already;
    report.skipped.extend(unreadable);
    report.skipped.sort();
    report.skipped.dedup();
    Ok(report)
}

pub fn do_open_inbox(state: &AppState) -> Result<(), String> {
    let info =
        lib_info(state).ok_or_else(|| missing_library_error(open_error_of(state).as_deref()))?;
    if info.layout != Layout::Organized {
        return Err(not_writable());
    }
    let inbox = info.inbox();
    if !info.read_only {
        std::fs::create_dir_all(extended(&inbox)).map_err(|e| e.to_string())?;
    }
    open_folder(&inbox).map_err(|e| tr("cmd.open_folder_failed", &[("error", &e.to_string())]))
}

/// Asks to abort the current job. Only acts on the job being processed now (a late click never hits
/// the next one). In `Placing` it is not aborted (short, journal-driven): this function then waits
/// until the placement is done.
pub fn request_cancel(state: &AppState) -> Result<(), String> {
    let id = {
        let q = lock_queue(state);
        let current = state
            .import
            .current_job
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let Some(id) = current else {
            return Ok(());
        };
        match q.jobs.iter().find(|j| j.id == id).map(|j| j.state) {
            Some(JobState::Placing) => id,
            Some(_) => {
                state.import.cancel.store(true, Ordering::SeqCst);
                return Ok(());
            }
            None => return Ok(()),
        }
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(120) {
        let still = {
            let q = lock_queue(state);
            q.jobs
                .iter()
                .any(|j| j.id == id && j.state == JobState::Placing)
        };
        if !still {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

pub fn read_import_settings(state: &AppState) -> ImportSettings {
    let s = settings::load(&state.settings_dir);
    ImportSettings {
        auto_delete_archives: s.auto_delete_archives,
        archive_days: s.archive_days,
        move_dropped_archives: s.move_dropped_archives,
        autostart: s.autostart,
        seven_zip_path: s.seven_zip_path,
    }
}

/// Searches for 7-Zip again and saves the outcome.
pub fn relocate_seven_zip(state: &AppState, s: &Settings) {
    let resource = state
        .resource_dir
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let found = sevenzip::locate(resource.as_deref(), s.seven_zip_path.as_deref());
    *state
        .import
        .seven_zip
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = found;
}

/// Validates and saves the import settings and searches for 7-Zip again (without autostart/waking).
pub fn apply_import_settings(state: &AppState, new: ImportSettings) -> Result<Settings, String> {
    if !(1..=3650).contains(&new.archive_days) {
        return Err(tr("imp.days_range", &[]));
    }
    let s = crate::commands::update_settings(state, |s| {
        s.auto_delete_archives = new.auto_delete_archives;
        s.archive_days = new.archive_days;
        s.move_dropped_archives = new.move_dropped_archives;
        s.autostart = new.autostart;
        s.seven_zip_path = new.seven_zip_path.filter(|p| !p.as_os_str().is_empty());
    })
    .map_err(|e| e.to_string())?;
    relocate_seven_zip(state, &s);
    Ok(s)
}

fn today() -> chrono::NaiveDate {
    chrono::Local::now().date_naive()
}

/// Runs `f` with the library lock held (so the worker does not place at the same time).
fn with_locked_writable_lib<T>(
    state: &AppState,
    f: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let guard = lock(state)?;
    let lib = guard
        .as_ref()
        .ok_or_else(|| missing_library_error(open_error_of(state).as_deref()))?;
    if lib.read_only() || lib.layout() != Layout::Organized {
        return Err(not_writable());
    }
    f(lib.root())
}

pub fn do_archive_list(state: &AppState) -> Result<Vec<ArchiveEntry>, String> {
    let info =
        lib_info(state).ok_or_else(|| missing_library_error(open_error_of(state).as_deref()))?;
    if info.layout != Layout::Organized {
        return Ok(Vec::new());
    }
    let s = settings::load(&state.settings_dir);
    let auto = s.auto_delete_archives.then_some(s.archive_days);
    archive_clean::list_archive(&info.root, today(), auto).map_err(|e| e.to_string())
}

pub fn do_archive_delete(
    state: &AppState,
    ids: &[String],
    force: bool,
) -> Result<CleanReport, String> {
    with_locked_writable_lib(state, |root| {
        archive_clean::delete_now(root, ids, force, today(), now_ts()).map_err(|e| e.to_string())
    })
}

pub fn do_archive_keep(state: &AppState, id: &str, days: u32) -> Result<String, String> {
    if !(1..=3650).contains(&days) {
        return Err(tr("imp.days_range", &[]));
    }
    with_locked_writable_lib(state, |root| {
        archive_clean::keep_longer(root, id, days, today()).map_err(|e| e.to_string())
    })
}

// ---------------------------------------------------------------------------------------------
// Commands

// Everything that can touch the library lock runs via `blocking` (not on the UI thread).

/// The built-in site passwords followed by the own list, in trying order (for the hint in the
/// password dialog).
#[tauri::command]
pub async fn known_archive_passwords(
    state: State<'_, SharedState>,
) -> Result<Vec<crate::import::passwords::KnownPassword>, String> {
    blocking(&state, |s| {
        let user = settings::load(&s.settings_dir).archive_passwords;
        Ok(crate::import::passwords::candidates(&user))
    })
    .await
}

/// Saves the own archive passwords (empty lines and duplicates are dropped).
#[tauri::command]
pub async fn set_archive_passwords(
    state: State<'_, SharedState>,
    passwords: Vec<String>,
) -> Result<(), String> {
    blocking(&state, move |s| {
        let mut clean: Vec<String> = Vec::new();
        for p in passwords {
            let p = p.trim().to_string();
            if !p.is_empty() && !clean.contains(&p) {
                clean.push(p);
            }
        }
        crate::commands::update_settings(s, |st| st.archive_passwords = clean)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn import_status(state: State<'_, SharedState>) -> Result<ImportStatus, String> {
    blocking(&state, |state| Ok(build_status(state))).await
}

#[tauri::command]
pub async fn import_queue(state: State<'_, SharedState>) -> Result<Vec<JobView>, String> {
    blocking(&state, |state| {
        // Loads/recovers if needed; with an unreadable queue the list is empty (the status says
        // why).
        let _ = with_queue(state, |_, _| ());
        Ok(queue_views(state))
    })
    .await
}

#[tauri::command]
pub async fn import_action(
    app: AppHandle,
    state: State<'_, SharedState>,
    job_id: String,
    action: UserAction,
) -> Result<(), String> {
    blocking(&state, move |state| {
        do_action(state, &job_id, action)?;
        emit_queue(&app, state);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn import_add_paths(
    app: AppHandle,
    state: State<'_, SharedState>,
    paths: Vec<String>,
) -> Result<FolderImportReport, String> {
    blocking(&state, move |state| {
        let r = do_add_dropped(state, paths)?;
        if r.queued > 0 || r.is_inbox {
            state.import.wake();
            emit_queue(&app, state);
        }
        Ok(r)
    })
    .await
}

/// Installs or updates MTool from the official zip; returns the new MTool folder.
#[tauri::command]
pub async fn mtool_install(
    state: State<'_, SharedState>,
    zip_path: String,
    target_dir: Option<String>,
) -> Result<String, String> {
    blocking(&state, move |state| {
        do_mtool_install(state, &zip_path, target_dir.as_deref())
    })
    .await
}

/// Installs or updates Locale Emulator from the official zip; returns the folder with `LEProc.exe`
/// (which also goes in the settings).
#[tauri::command]
pub async fn locale_emu_install(
    state: State<'_, SharedState>,
    zip_path: String,
    target_dir: Option<String>,
) -> Result<String, String> {
    blocking(&state, move |state| {
        do_locale_emu_install(state, &zip_path, target_dir.as_deref())
    })
    .await
}

/// Default parent folder for Locale Emulator (the managed folder).
#[tauri::command]
pub fn locale_emu_default_install_dir() -> Result<String, String> {
    crate::mtool::managed_tools_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| tr("le.invalid", &[]))
}

/// Default parent folder for MTool (the managed folder), for display in the install choice.
#[tauri::command]
pub fn mtool_default_install_dir() -> Result<String, String> {
    crate::mtool::managed_tools_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| tr("mtool.invalid", &[]))
}

#[tauri::command]
pub async fn import_add_folder(
    app: AppHandle,
    state: State<'_, SharedState>,
    path: String,
) -> Result<FolderImportReport, String> {
    import_add_paths(app, state, vec![path]).await
}

#[tauri::command]
pub async fn import_set_enabled(
    app: AppHandle,
    state: State<'_, SharedState>,
    enabled: bool,
) -> Result<ImportStatus, String> {
    blocking(&state, move |state| {
        do_set_enabled(state, enabled)?;
        let _ = crate::import_worker::refresh_pause(state);
        emit_queue(&app, state);
        Ok(build_status(state))
    })
    .await
}

#[tauri::command]
pub async fn import_open_inbox(state: State<'_, SharedState>) -> Result<(), String> {
    blocking(&state, do_open_inbox).await
}

#[tauri::command]
pub async fn import_cancel_current(state: State<'_, SharedState>) -> Result<(), String> {
    blocking(&state, request_cancel).await
}

#[tauri::command]
pub async fn archive_list(state: State<'_, SharedState>) -> Result<Vec<ArchiveEntry>, String> {
    blocking(&state, do_archive_list).await
}

#[tauri::command]
pub async fn archive_delete(
    app: AppHandle,
    state: State<'_, SharedState>,
    ids: Vec<String>,
    force: bool,
) -> Result<CleanReport, String> {
    let report = blocking(&state, move |state| do_archive_delete(state, &ids, force)).await?;
    if !report.deleted.is_empty() {
        emit_library_changed(&app);
    }
    Ok(report)
}

#[tauri::command]
pub async fn archive_keep(
    state: State<'_, SharedState>,
    id: String,
    days: u32,
) -> Result<String, String> {
    blocking(&state, move |state| do_archive_keep(state, &id, days)).await
}

#[tauri::command]
pub fn get_import_settings(state: State<'_, SharedState>) -> ImportSettings {
    read_import_settings(&state)
}

#[tauri::command]
pub async fn set_import_settings(
    app: AppHandle,
    state: State<'_, SharedState>,
    settings: ImportSettings,
) -> Result<ImportStatus, String> {
    blocking(&state, move |state| {
        let s = apply_import_settings(state, settings)?;
        // A failed autostart synchronization is a warning, not an error: the settings are saved and
        // the worker must look again anyway (7-Zip was searched again).
        let sync = crate::background::sync_autostart(&app, s.autostart);
        state.import.wake();
        let mut status = build_status(state);
        if let Err(e) = sync {
            status.warning = Some(e);
        }
        Ok(status)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_messages_for_import() {
        use crate::i18n::{Lang, tr_in};
        assert_eq!(
            tr_in(Lang::En, "imp.organize_first", &[]),
            "Organize your library first; importing only works with the organized layout"
        );
        assert_eq!(
            tr_in(
                Lang::En,
                "imp.folder_belongs_to",
                &[("what", "the archive")]
            ),
            "This folder is part of the archive of the library; choose a different folder."
        );
        assert_eq!(
            tr_in(Lang::En, "att_short.password_required", &[]),
            "password required"
        );
        assert_eq!(
            tr_in(
                Lang::En,
                "worker.attention_body",
                &[("name", "a.zip"), ("reason", "failed")]
            ),
            "Attention needed: a.zip — failed"
        );
    }
    use crate::import::queue::JobState;
    use std::fs;

    fn job_with(state: JobState, attention: Option<AttentionReason>) -> ImportJob {
        let mut q = Queue::default();
        q.enqueue(
            vec![PartStamp {
                path: PathBuf::from(r"C:\Bieb\inbox\A.zip"),
                size: 10,
                mtime: 5,
            }],
            false,
            "20261201-120000-0001".into(),
            1,
        );
        let mut j = q.jobs.remove(0);
        j.state = state;
        j.attention = attention;
        j
    }

    #[test]
    fn job_view_has_actions() {
        let j = job_with(
            JobState::Attention,
            Some(AttentionReason::SameVersion {
                game: "G".into(),
                folder: "v1".into(),
            }),
        );
        let v = JobView {
            actions: allowed_actions(&j),
            job: j,
        };
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(
            json["actions"],
            serde_json::json!(["replace", "asSeparateVersion", "skip"])
        );
        assert_eq!(json["state"], "attention");
        assert_eq!(json["id"], "20261201-120000-0001");
        assert_eq!(json["attention"]["type"], "sameVersion");
    }

    #[test]
    fn add_paths_classifies() {
        let lib = Path::new(r"C:\Bieb");
        let paths: Vec<PathBuf> = [
            r"C:\Bieb\inbox\A.zip",
            r"C:\Downloads\B.part2.rar",
            r"C:\Downloads\B.part1.rar",
            r"C:\Downloads\notes.txt",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let sets = classify_drop(lib, &paths);
        assert_eq!(sets.len(), 2);
        assert_eq!(
            sets[0],
            (vec![PathBuf::from(r"C:\Bieb\inbox\A.zip")], false)
        );
        assert_eq!(
            sets[1],
            (
                vec![
                    PathBuf::from(r"C:\Downloads\B.part1.rar"),
                    PathBuf::from(r"C:\Downloads\B.part2.rar")
                ],
                true
            )
        );
    }

    #[test]
    fn pause_reason_texts() {
        let ok = |has, layout, ro, sz: Option<&str>, org, qe: Option<&str>| {
            pause_reason(has, layout, ro, true, sz, org, qe)
        };
        assert_eq!(
            pause_reason(true, Layout::Organized, false, false, None, false, None).as_deref(),
            Some("Importeren staat uit voor deze bibliotheek")
        );
        assert_eq!(ok(true, Layout::Organized, false, None, false, None), None);
        assert!(
            ok(false, Layout::Organized, false, None, false, None)
                .unwrap()
                .contains("bibliotheek")
        );
        assert!(
            ok(true, Layout::Legacy, false, None, false, None)
                .unwrap()
                .contains("Organiseer eerst")
        );
        assert!(
            ok(true, Layout::Organized, true, None, false, None)
                .unwrap()
                .contains("alleen-lezen")
        );
        let sz = ok(true, Layout::Organized, false, Some("weg"), false, None).unwrap();
        assert!(sz.starts_with("7-Zip niet gevonden — "), "{sz}");
        assert!(
            ok(true, Layout::Organized, false, None, true, None)
                .unwrap()
                .contains("organizer")
        );
        assert_eq!(
            ok(true, Layout::Organized, false, None, false, Some("kapot")).as_deref(),
            Some("kapot")
        );
    }

    #[test]
    fn mtool_zip_is_routed_away_from_game_import() {
        use crate::sevenzip::{FakeArchive, FakeExtractor};
        let mut ex = FakeExtractor::default();
        let arc = |files: &[&str]| FakeArchive {
            files: files
                .iter()
                .map(|f| (f.to_string(), b"x".to_vec()))
                .collect(),
            header_encrypted: false,
            ..Default::default()
        };
        ex.archives.insert(
            "mtool.zip".into(),
            arc(&[
                "MTool/Tool/MTool.exe",
                "MTool/Tool/loaders/MToolLauncher.exe",
            ]),
        );
        ex.archives
            .insert("game.zip".into(), arc(&["Game/MTool.exe", "Game/Game.exe"]));
        let files = vec![
            PathBuf::from(r"D:\x\MTool.zip"),
            PathBuf::from(r"D:\x\Game.zip"),
            PathBuf::from(r"D:\x\other.7z"),
        ];
        let (rest, mtool, le) = split_tool_packages(&ex, files);
        assert_eq!(mtool, vec![r"D:\x\MTool.zip".to_string()]);
        assert!(le.is_empty());
        assert_eq!(rest.len(), 2);
        assert!(rest.iter().all(|p| !p.ends_with("MTool.zip")));
    }

    #[test]
    fn le_zip_is_routed_away_from_game_import() {
        use crate::sevenzip::{FakeArchive, FakeExtractor};
        let mut ex = FakeExtractor::default();
        let arc = |files: &[&str]| FakeArchive {
            files: files
                .iter()
                .map(|f| (f.to_string(), b"x".to_vec()))
                .collect(),
            header_encrypted: false,
            ..Default::default()
        };
        ex.archives.insert(
            "le.zip".into(),
            arc(&[
                "Locale Emulator/LEProc.exe",
                "Locale Emulator/LoaderDll.dll",
                "Locale Emulator/LocaleEmulator.dll",
            ]),
        );
        ex.archives.insert(
            "game.zip".into(),
            arc(&["Game/LEProc.exe", "Game/Game.exe"]),
        );
        let files = vec![
            PathBuf::from(r"D:\x\LE.zip"),
            PathBuf::from(r"D:\x\Game.zip"),
            PathBuf::from(r"D:\x\other.7z"),
        ];
        let (rest, mtool, le) = split_tool_packages(&ex, files);
        assert!(mtool.is_empty());
        assert_eq!(le, vec![r"D:\x\LE.zip".to_string()]);
        assert_eq!(rest.len(), 2);
        assert!(rest.iter().all(|p| !p.ends_with("LE.zip")));
        // From a dragged folder: only single-file sets.
        let sets = vec![
            (vec![PathBuf::from(r"D:\x\sub\LE.zip")], true),
            (vec![PathBuf::from(r"D:\x\Game.zip")], true),
        ];
        let (rest, mtool, le) = split_tool_sets(&ex, sets);
        assert!(mtool.is_empty());
        assert_eq!(le, vec![r"D:\x\sub\LE.zip".to_string()]);
        assert_eq!(rest.len(), 1);
    }

    #[test]
    fn mtool_zip_in_dropped_folder_is_not_imported_as_game() {
        use crate::sevenzip::{FakeArchive, FakeExtractor};
        let mut ex = FakeExtractor::default();
        let arc = |files: &[&str]| FakeArchive {
            files: files
                .iter()
                .map(|f| (f.to_string(), b"x".to_vec()))
                .collect(),
            header_encrypted: false,
            ..Default::default()
        };
        ex.archives.insert(
            "mtool.zip".into(),
            arc(&[
                "MTool/Tool/MTool.exe",
                "MTool/Tool/loaders/MToolLauncher.exe",
            ]),
        );
        ex.archives
            .insert("game.zip".into(), arc(&["Game/Game.exe"]));
        let sets = vec![
            (vec![PathBuf::from(r"D:\x\sub\MTool.zip")], true),
            (vec![PathBuf::from(r"D:\x\Game.zip")], true),
            (
                vec![
                    PathBuf::from(r"D:\x\Multi.part1.rar"),
                    PathBuf::from(r"D:\x\Multi.part2.rar"),
                ],
                true,
            ),
        ];
        let (rest, found, _) = split_tool_sets(&ex, sets);
        assert_eq!(found, vec![r"D:\x\sub\MTool.zip".to_string()]);
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn import_settings_round_trip() {
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(cfg.path().to_path_buf(), None, None);
        let bad = ImportSettings {
            auto_delete_archives: true,
            archive_days: 0,
            move_dropped_archives: false,
            autostart: false,
            seven_zip_path: None,
        };
        assert!(apply_import_settings(&state, bad.clone()).is_err());
        let too_long = ImportSettings {
            archive_days: 3651,
            ..bad.clone()
        };
        assert!(apply_import_settings(&state, too_long).is_err());
        // Nothing saved after a refusal.
        assert!(!settings::load(cfg.path()).auto_delete_archives);

        let good = ImportSettings {
            archive_days: 45,
            ..bad
        };
        apply_import_settings(&state, good.clone()).unwrap();
        assert_eq!(read_import_settings(&state), good);
        let s = settings::load(cfg.path());
        assert_eq!(s.archive_days, 45);
        assert!(s.auto_delete_archives);
        assert!(!s.autostart);
        assert!(!s.move_dropped_archives);
    }

    #[test]
    fn import_settings_old_payload_defaults_to_moving() {
        let s: ImportSettings = serde_json::from_str(
            r#"{"autoDeleteArchives":false,"archiveDays":30,"autostart":true,"sevenZipPath":null}"#,
        )
        .unwrap();
        assert!(s.move_dropped_archives);
    }

    #[test]
    fn broken_queue_is_reported_and_never_overwritten() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        let qp = import_dir(&lib).join("queue.json");
        fs::create_dir_all(qp.parent().unwrap()).unwrap();
        fs::write(&qp, "{kapot").unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(
            cfg.path().to_path_buf(),
            Some(crate::library::Library::open(&lib, "HOST").unwrap()),
            None,
        );
        let err = with_queue(&state, |_, _| ()).unwrap_err();
        assert!(err.starts_with("Importwachtrij is beschadigd: "), "{err}");
        assert!(do_add_paths(&state, vec![]).is_err());
        assert!(do_action(&state, "x", UserAction::Skip).is_err());
        assert_eq!(fs::read_to_string(&qp).unwrap(), "{kapot");
        assert!(state.import.queue_error.lock().unwrap().is_some());
    }

    #[test]
    fn switching_libraries_never_mixes_queues() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        crate::fixtures::make_import_library(&a);
        let b = t.path().join("b");
        fs::create_dir_all(b.join("Loose_v1")).unwrap(); // content, no `common`: Legacy
        fs::write(b.join("Loose_v1").join("Loose.exe"), b"x").unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(
            cfg.path().to_path_buf(),
            Some(crate::library::Library::open(&a, "HOST").unwrap()),
            None,
        );
        let archive = a.join("inbox").join("Gladiator Who Fucks v0.9.rar");
        let stamp = stamp_of(&archive).unwrap();
        with_queue(&state, |info, q| {
            q.enqueue(vec![stamp], false, "20261201-120000-00a1".into(), 1);
            persist_queue(info, q);
        })
        .unwrap();
        let qa = import_dir(&a).join("queue.json");
        let on_disk_before = fs::read_to_string(&qa).unwrap();

        // A -> Legacy B: B shows an empty queue and touches nothing.
        *state.library.lock().unwrap() = Some(crate::library::Library::open(&b, "HOST").unwrap());
        let seen_in_b = with_queue(&state, |info, q| {
            persist_queue(info, q); // must be ignored (not writable)
            q.jobs.len()
        })
        .unwrap();
        assert_eq!(seen_in_b, 0);
        assert!(!import_dir(&b).exists(), "B krijgt geen importmap");
        assert!(!crate::import_worker::process_next(
            &state,
            &crate::sevenzip::FakeExtractor::default(),
            &NoUi
        ));

        // Back to A: same jobs, file unchanged.
        *state.library.lock().unwrap() = Some(crate::library::Library::open(&a, "HOST").unwrap());
        let ids: Vec<String> =
            with_queue(&state, |_, q| q.jobs.iter().map(|j| j.id.clone()).collect()).unwrap();
        assert_eq!(ids, vec!["20261201-120000-00a1".to_string()]);
        assert_eq!(fs::read_to_string(&qa).unwrap(), on_disk_before);
    }

    struct NoUi;
    impl crate::import_worker::Ui for NoUi {
        fn queue_changed(&self, _: Vec<JobView>) {}
        fn progress(&self, _: &str, _: JobState, _: Option<u8>) {}
        fn library_changed(&self) {}
        fn notify(&self, _: &str, _: &str) {}
    }

    #[test]
    fn action_skip_cleans_staging_and_password_stays_in_memory() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(
            cfg.path().to_path_buf(),
            Some(crate::library::Library::open(&lib, "HOST").unwrap()),
            None,
        );
        let archive = lib.join("inbox").join("Gladiator Who Fucks v0.9.rar");
        let id = with_queue(&state, |_, q| {
            let (size, mtime) = {
                let s = stamp_of(&archive).unwrap();
                (s.size, s.mtime)
            };
            q.enqueue(
                vec![PartStamp {
                    path: archive.clone(),
                    size,
                    mtime,
                }],
                false,
                "20261201-120000-0002".into(),
                1,
            );
            q.jobs[0].state = JobState::Attention;
            q.jobs[0].attention = Some(AttentionReason::PasswordRequired);
            q.jobs[0].staging_kept = true;
            q.jobs[0].id.clone()
        })
        .unwrap();
        let staging = crate::import::staging::staging_dir(&lib, &id).unwrap();
        fs::create_dir_all(staging.join("x")).unwrap();

        do_action(
            &state,
            &id,
            UserAction::Password {
                password: "geheim".into(),
            },
        )
        .unwrap();
        assert_eq!(
            state
                .import
                .passwords
                .lock()
                .unwrap()
                .get(&id)
                .map(String::as_str),
            Some("geheim")
        );
        let on_disk = fs::read_to_string(import_dir(&lib).join("queue.json")).unwrap();
        assert!(!on_disk.contains("geheim"));
        assert!(staging.exists(), "wachtwoord ruimt staging niet op");

        with_queue(&state, |_, q| {
            q.jobs[0].state = JobState::Attention;
            q.jobs[0].attention = Some(AttentionReason::PasswordRequired);
        })
        .unwrap();
        do_action(&state, &id, UserAction::Skip).unwrap();
        assert!(!staging.exists());
        assert_eq!(queue_views(&state)[0].job.state, JobState::Skipped);
        assert!(archive.exists(), "het archief blijft altijd staan");
    }

    #[test]
    fn add_paths_enqueues_external_and_inbox_sets() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        let ext = t.path().join("downloads");
        fs::create_dir_all(&ext).unwrap();
        fs::write(ext.join("X.part1.rar"), "1").unwrap();
        fs::write(ext.join("X.part2.rar"), "2").unwrap();
        fs::write(ext.join("notes.txt"), "n").unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(
            cfg.path().to_path_buf(),
            Some(crate::library::Library::open(&lib, "HOST").unwrap()),
            None,
        );
        let n = do_add_paths(
            &state,
            vec![
                ext.join("X.part1.rar").to_string_lossy().into_owned(),
                ext.join("X.part2.rar").to_string_lossy().into_owned(),
                ext.join("notes.txt").to_string_lossy().into_owned(),
                ext.join("bestaatniet.zip").to_string_lossy().into_owned(),
                lib.join("inbox")
                    .join("TameIt2-prod-PC-0.13.0.239.7z")
                    .to_string_lossy()
                    .into_owned(),
            ],
        )
        .unwrap();
        assert_eq!(n, 2);
        let views = queue_views(&state);
        let x = views.iter().find(|v| v.job.parts.len() == 2).unwrap();
        assert!(x.job.external);
        assert!(x.job.move_after, "gesleepte bestanden worden verplaatst");
        let tame = views.iter().find(|v| v.job.parts.len() == 1).unwrap();
        assert!(!tame.job.external);
        assert!(!tame.job.move_after);
        // Dragging again makes no duplicate jobs.
        let again = do_add_paths(
            &state,
            vec![ext.join("X.part1.rar").to_string_lossy().into_owned()],
        )
        .unwrap();
        assert_eq!(again, 0);
    }

    fn folder_state(lib: &Path) -> (tempfile::TempDir, AppState) {
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(
            cfg.path().to_path_buf(),
            Some(crate::library::Library::open(lib, "HOST").unwrap()),
            None,
        );
        (cfg, state)
    }

    fn tree(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut todo = vec![root.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                let len = if p.is_dir() {
                    todo.push(p.clone());
                    0
                } else {
                    p.metadata().unwrap().len()
                };
                out.push(format!("{rel}:{len}"));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn add_folder_queues_external_sets_and_counts_known_ones() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        let ext = t.path().join("downloads");
        for f in [
            "a.zip",
            "sub/b.rar",
            "sub/deep/c.7z",
            "multi/M.part1.rar",
            "multi/M.part2.rar",
            "gap/G.part1.rar",
            "gap/G.part3.rar",
            "dl/D.zip",
            "dl/D.zip.crdownload",
            "notes.txt",
        ] {
            let p = ext.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        let (_cfg, state) = folder_state(&lib);
        let before_ext = tree(&ext);
        let before_lib: Vec<String> = tree(&lib)
            .into_iter()
            .filter(|l| !l.starts_with(".launcher"))
            .collect();

        let r = do_add_dropped(&state, vec![ext.to_string_lossy().into_owned()]).unwrap();
        assert_eq!((r.queued, r.already), (4, 0));
        assert_eq!(r.incomplete, vec!["D", "G"]);
        assert!(r.import_disabled, "importeren staat standaard uit");
        assert!(!r.is_inbox);
        let views = queue_views(&state);
        assert_eq!(views.len(), 4);
        assert!(views.iter().all(|v| v.job.external));
        assert!(
            views.iter().all(|v| !v.job.move_after),
            "Map importeren verplaatst niets"
        );
        assert!(views.iter().any(|v| v.job.parts.len() == 2));

        let again = do_add_dropped(&state, vec![ext.to_string_lossy().into_owned()]).unwrap();
        assert_eq!((again.queued, again.already), (0, 4));

        // Nothing moved or written outside .launcher.
        assert_eq!(tree(&ext), before_ext);
        let after_lib: Vec<String> = tree(&lib)
            .into_iter()
            .filter(|l| !l.starts_with(".launcher"))
            .collect();
        assert_eq!(after_lib, before_lib);
    }

    #[test]
    fn add_folder_refuses_library_internals_and_wakes_for_inbox() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        let (_cfg, state) = folder_state(&lib);
        let s = |p: PathBuf| vec![p.to_string_lossy().into_owned()];
        let own = "Kies niet de bibliotheekmap zelf; kies de map met de archieven.";
        let part = |what: &str| {
            format!("Deze map hoort bij {what} van de bibliotheek; kies een andere map.")
        };
        fs::create_dir_all(lib.join("staging")).unwrap();
        for (bad, msg) in [
            (lib.clone(), own.to_string()),
            (lib.join("common"), part("de gamemap (common)")),
            (
                lib.join("common").join("TameIt2"),
                part("de gamemap (common)"),
            ),
            (lib.join("archive"), part("het archief")),
            (lib.join("staging"), part("de tijdelijke map (staging)")),
            (
                lib.join(".launcher"),
                part("de interne map van de launcher"),
            ),
        ] {
            assert_eq!(
                do_add_dropped(&state, s(bad.clone())).unwrap_err(),
                msg,
                "{bad:?}"
            );
        }
        assert!(queue_views(&state).is_empty());

        let r = do_add_dropped(&state, s(lib.join("inbox"))).unwrap();
        assert!(r.is_inbox);
        assert_eq!((r.queued, r.already), (0, 0));
        assert!(queue_views(&state).is_empty());
    }

    #[test]
    fn add_folder_containing_the_library_skips_its_own_dirs() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        fs::write(t.path().join("own.zip"), "z").unwrap();
        let (_cfg, state) = folder_state(&lib);
        let r = do_add_dropped(&state, vec![t.path().to_string_lossy().into_owned()]).unwrap();
        assert_eq!(r.queued, 1);
        assert!(queue_views(&state)[0].job.archive.ends_with("own.zip"));
    }

    #[test]
    fn add_folder_reports_enabled_library() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        crate::fixtures::make_import_library(&lib);
        set_import_enabled(&lib, true).unwrap();
        let ext = t.path().join("d");
        fs::create_dir_all(&ext).unwrap();
        fs::write(ext.join("a.zip"), "z").unwrap();
        fs::write(ext.join("loose.zip"), "z").unwrap();
        let (_cfg, state) = folder_state(&lib);
        // A loose folder and a loose file at the same time (as when dragging).
        let r = do_add_dropped(
            &state,
            vec![
                ext.to_string_lossy().into_owned(),
                ext.join("a.zip").to_string_lossy().into_owned(),
            ],
        )
        .unwrap();
        assert!(!r.import_disabled);
        assert_eq!((r.queued, r.already), (2, 1));
    }
}
