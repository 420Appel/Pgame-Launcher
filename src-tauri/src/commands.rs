use crate::i18n::tr;
use crate::import::queue::Queue;
use crate::import::watch::HeldGroup;
use crate::launch::open_folder;
use crate::library::Library;
use crate::model::{GameSummary, LaunchTarget, ScanMode, ScanReport};
use crate::organizer::plan::ReorgPlan;
use crate::settings::{self, Settings};
use crate::sevenzip::SevenZipInfo;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;

/// Error message for "no library set" (in the current language).
pub(crate) fn no_library() -> String {
    tr("err.no_library", &[])
}

/// Shared app state: folder with settings and the (optionally opened) library.
pub struct AppState {
    pub settings_dir: PathBuf,
    pub library: Mutex<Option<Library>>,
    /// Cause of why the saved library could not be opened at startup.
    pub open_error: Mutex<Option<String>>,
    /// The most recently made reorganization proposal (for checking and executing).
    pub plan: Mutex<Option<ReorgPlan>>,
    /// The most recently made merge proposal (Add folder); separate from `plan`.
    pub merge_plan: Mutex<Option<crate::organizer::merge::MergePlan>>,
    /// State of the import queue and the background threads.
    pub import: ImportState,
    /// Resource folder of the app (for the bundled 7-Zip).
    pub resource_dir: Mutex<Option<PathBuf>>,
    /// An organizer run (execute/resume/undo) is in progress; the import pauses then.
    pub organizer_busy: AtomicBool,
    /// User pressed Stop during "Add folder" (checked after each item).
    pub merge_cancel: AtomicBool,
    /// Serializes read-modify-write of the settings (see `update_settings`).
    pub settings_lock: Mutex<()>,
    /// Play time: the tracker and running launches (mutex order: library -> import.queue ->
    /// tracker).
    pub play: crate::play_commands::PlayState,
    /// Metadata worker: queue, shared fetcher and the `game.json` slot of the scrapers.
    pub meta: crate::scrape::worker::MetaWork,
    /// Update check: whether a run is active, and the shared fetcher for `checker.php`.
    pub updates: crate::updates::run::UpdateState,
    /// Most recently opened download page of a main site (memory only, 24 hours).
    pub download_hint: Mutex<Option<crate::update_commands::DownloadHint>>,
}

/// Reads, modifies and saves the settings under one lock, so concurrent writers (organizer, import,
/// system tray) do not overwrite each other's fields.
pub fn update_settings(
    state: &AppState,
    f: impl FnOnce(&mut Settings),
) -> std::io::Result<Settings> {
    let _guard = state
        .settings_lock
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let mut s = settings::load(&state.settings_dir);
    f(&mut s);
    settings::save(&state.settings_dir, &s)?;
    Ok(s)
}

impl AppState {
    pub fn new(
        settings_dir: PathBuf,
        library: Option<Library>,
        open_error: Option<String>,
    ) -> AppState {
        AppState {
            settings_dir,
            library: Mutex::new(library),
            open_error: Mutex::new(open_error),
            plan: Mutex::new(None),
            merge_plan: Mutex::new(None),
            import: ImportState::default(),
            resource_dir: Mutex::new(None),
            organizer_busy: AtomicBool::new(false),
            merge_cancel: AtomicBool::new(false),
            settings_lock: Mutex::new(()),
            play: Default::default(),
            meta: Default::default(),
            updates: Default::default(),
            download_hint: Mutex::new(None),
        }
    }
}

/// State of the import.
///
/// Mutex order, always: `AppState::library` -> `import.queue` (never the reverse), and
/// `import.queue` -> the other small mutexes below. Do not hold `library` during long work outside
/// the placement itself; `prepare` (extraction) runs without any lock.
pub struct ImportState {
    pub queue: Mutex<Queue>,
    /// Set if `queue.json` is unreadable: the queue is then never saved.
    pub queue_error: Mutex<Option<String>>,
    /// What is in `queue`: (library, loaded+recovered as writable). Only touch under the `queue`
    /// lock.
    pub loaded_for: Mutex<Option<(PathBuf, bool)>>,
    /// job id -> password; in memory only.
    pub passwords: Mutex<HashMap<String, String>>,
    /// Abort the current job (Stop) or shut down.
    pub cancel: AtomicBool,
    /// Id of the job the worker is currently processing; only touch under the `queue` lock. "Stop"
    /// only acts on that job, so a late click never aborts the next job.
    pub current_job: Mutex<Option<String>>,
    /// The app is shutting down: worker and guard stop, a running job goes back to `Waiting`.
    pub quitting: AtomicBool,
    /// Worker is busy with Checking/Extracting/Placing.
    pub busy: AtomicBool,
    /// Wake the worker on a new job or action.
    pub wake: (Mutex<bool>, Condvar),
    pub paused_reason: Mutex<Option<String>>,
    pub seven_zip: Mutex<Result<SevenZipInfo, String>>,
    /// Groups in the inbox that are not finished yet (downloading, part missing).
    pub held: Mutex<Vec<HeldGroup>>,
}

impl Default for ImportState {
    fn default() -> Self {
        ImportState {
            queue: Mutex::new(Queue::default()),
            queue_error: Mutex::new(None),
            loaded_for: Mutex::new(None),
            passwords: Mutex::new(HashMap::new()),
            cancel: AtomicBool::new(false),
            current_job: Mutex::new(None),
            quitting: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            wake: (Mutex::new(false), Condvar::new()),
            paused_reason: Mutex::new(None),
            seven_zip: Mutex::new(Err(tr("err.sevenzip_not_searched", &[]))),
            held: Mutex::new(Vec::new()),
        }
    }
}

impl ImportState {
    /// Wakes the worker.
    pub fn wake(&self) {
        let (flag, cv) = &self.wake;
        *flag.lock().unwrap_or_else(|p| p.into_inner()) = true;
        cv.notify_all();
    }

    /// Waits until the worker is woken or the time is up; returns `true` on a wake-up.
    pub fn wait_wake(&self, timeout: Duration) -> bool {
        let (flag, cv) = &self.wake;
        let guard = flag.lock().unwrap_or_else(|p| p.into_inner());
        let (mut guard, _) = cv
            .wait_timeout_while(guard, timeout, |woken| !*woken)
            .unwrap_or_else(|p| p.into_inner());
        std::mem::replace(&mut *guard, false)
    }
}

pub type SharedState = Arc<AppState>;

pub fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".to_string())
}

pub(crate) fn lock(state: &AppState) -> Result<MutexGuard<'_, Option<Library>>, String> {
    Ok(state.library.lock().unwrap_or_else(|poisoned| {
        eprintln!("waarschuwing: bibliotheek-lock was vergiftigd, hersteld");
        poisoned.into_inner()
    }))
}

/// Plan lock; a poisoned lock is recovered instead of making every following command fail.
pub(crate) fn lock_plan(state: &AppState) -> MutexGuard<'_, Option<ReorgPlan>> {
    state.plan.lock().unwrap_or_else(|poisoned| {
        eprintln!("waarschuwing: plan-lock was vergiftigd, hersteld");
        poisoned.into_inner()
    })
}

/// Lock on the merge proposal (like `lock_plan`).
pub(crate) fn lock_merge_plan(
    state: &AppState,
) -> MutexGuard<'_, Option<crate::organizer::merge::MergePlan>> {
    state.merge_plan.lock().unwrap_or_else(|poisoned| {
        eprintln!("waarschuwing: samenvoeg-plan-lock was vergiftigd, hersteld");
        poisoned.into_inner()
    })
}

/// Clears the saved proposal (the library has changed, the proposal is stale).
pub(crate) fn clear_plan(state: &AppState) {
    *lock_plan(state) = None;
    *lock_merge_plan(state) = None;
}

pub(crate) fn open_error_of(state: &AppState) -> Option<String> {
    state.open_error.lock().ok().and_then(|g| g.clone())
}

/// Error message for a missing library: the real cause if known.
pub(crate) fn missing_library_error(open_error: Option<&str>) -> String {
    match open_error {
        Some(cause) => tr("err.library_open_failed", &[("cause", cause)]),
        None => no_library(),
    }
}

/// Outcome of `list_games` without an opened library: an open error is an error; without a
/// configured path (first start) the list is simply empty.
fn games_without_library(open_error: Option<&str>) -> Result<Vec<GameSummary>, String> {
    match open_error {
        Some(_) => Err(missing_library_error(open_error)),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn with_lib<T>(
    state: &AppState,
    f: impl FnOnce(&mut Library) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = lock(state)?;
    match guard.as_mut() {
        Some(lib) => f(lib),
        None => Err(missing_library_error(open_error_of(state).as_deref())),
    }
}

/// Tries to reopen the saved library (disk connected again).
fn reopen_from_settings(state: &AppState) -> Result<(), String> {
    let Some(path) = settings::load(&state.settings_dir).library_path else {
        return Err(no_library());
    };
    match open_library(&path) {
        Ok(lib) => {
            *lock(state)? = Some(lib);
            if let Ok(mut e) = state.open_error.lock() {
                *e = None;
            }
            Ok(())
        }
        Err(e) => {
            let msg = e.to_string();
            if let Ok(mut slot) = state.open_error.lock() {
                *slot = Some(msg.clone());
            }
            Err(missing_library_error(Some(&msg)))
        }
    }
}

pub(crate) fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Converts a user-chosen path into a `LaunchTarget`; the path must be inside the version folder.
fn target_from_path(version_dir: &Path, path: &Path) -> Result<LaunchTarget, String> {
    let outside = || tr("cmd.target_outside", &[]);
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(outside());
    }
    let dir = version_dir
        .canonicalize()
        .unwrap_or_else(|_| version_dir.to_path_buf());
    let full = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !full.starts_with(&dir) {
        return Err(outside());
    }
    if !full.is_file() {
        return Err(tr("cmd.target_not_file", &[]));
    }
    let is_html = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    Ok(if is_html {
        LaunchTarget::Html(path.to_path_buf())
    } else {
        LaunchTarget::Exe(path.to_path_buf())
    })
}

pub(crate) fn open_library(path: &Path) -> Result<Library, String> {
    Library::open(path, &host_name()).map_err(|e| e.to_string())
}

/// Runs a scan, except on a read-only library: that gives an empty result.
fn scan_unless_read_only(lib: &mut Library) -> Result<ScanReport, String> {
    if lib.read_only() {
        return Ok(ScanReport {
            added: 0,
            removed: 0,
            unchanged: 0,
            rescanned: 0,
        });
    }
    lib.rescan().map_err(|e| e.to_string())
}

/// Records "last played"; failure (e.g. read-only) must not report a started game as an error.
pub(crate) fn mark_played_best_effort(lib: &mut Library, version_id: i64) {
    if !lib.read_only() {
        let _ = lib.mark_played(version_id, now_ts());
    }
}

/// Runs blocking work (mutex, disk, database) off the UI thread.
pub(crate) async fn blocking<T, F>(state: &State<'_, SharedState>, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> Result<T, String> + Send + 'static,
{
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&state))
        .await
        .map_err(|e| e.to_string())?
}

/// The settings as the frontend sees them: keys and tokens never go outside, only whether they are
/// set.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    #[serde(flatten)]
    pub settings: Settings,
    pub has_sgdb_key: bool,
    pub has_bangumi_token: bool,
    /// Portable mode (data next to the exe) is active.
    pub portable: bool,
    /// The `data` folder next to the exe; only filled in portable mode or after a failed fallback.
    pub portable_dir: Option<String>,
    /// A `portable` file exists but `data` is not usable: AppData is used.
    pub portable_fallback: bool,
}

pub fn settings_view(mut s: Settings) -> SettingsView {
    let has_sgdb_key = s.sgdb_api_key.as_deref().is_some_and(|k| !k.is_empty());
    let has_bangumi_token = s.bangumi_token.as_deref().is_some_and(|k| !k.is_empty());
    s.sgdb_api_key = None;
    s.bangumi_token = None;
    SettingsView {
        settings: s,
        has_sgdb_key,
        has_bangumi_token,
        portable: crate::paths::current().is_some_and(|r| r.portable),
        portable_dir: crate::paths::current()
            .filter(|r| r.portable || r.fallback)
            .map(|r| r.data_dir.to_string_lossy().into_owned()),
        portable_fallback: crate::paths::current().is_some_and(|r| r.fallback),
    }
}

#[tauri::command]
pub fn get_settings(state: State<'_, SharedState>) -> SettingsView {
    let mut s = settings::load(&state.settings_dir);
    // The frontend always gets a valid, resolved language code.
    s.language = Some(
        crate::i18n::resolve_language(s.language.as_deref())
            .code()
            .to_string(),
    );
    settings_view(s)
}

/// VNDB: whether to include tags from the "ero" category.
#[tauri::command]
pub fn set_vndb_ero_tags(state: State<'_, SharedState>, enabled: bool) -> Result<(), String> {
    update_settings(&state, |s| s.vndb_ero_tags = enabled)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Saves the SteamGridDB key (`sgdb`) or Bangumi token (`bangumi`); empty clears the value.
#[tauri::command]
pub fn set_source_secret(
    state: State<'_, SharedState>,
    site: String,
    value: String,
) -> Result<(), String> {
    let v = Some(value.trim().to_string()).filter(|v| !v.is_empty());
    match site.as_str() {
        "sgdb" => update_settings(&state, |s| s.sgdb_api_key = v),
        "bangumi" => update_settings(&state, |s| s.bangumi_token = v),
        _ => return Err(tr("scrape.unknown_site", &[("site", &site)])),
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Turns a metadata source on or off (F95Zone follows `f95Enabled`, see `f95_set_enabled`).
#[tauri::command]
pub fn set_source_enabled(
    state: State<'_, SharedState>,
    site: String,
    enabled: bool,
) -> Result<(), String> {
    if !settings::SOURCE_IDS.contains(&site.as_str()) || site == "f95" {
        return Err(tr("scrape.unknown_site", &[("site", &site)]));
    }
    // A changed setting is a new chance for a previously blocked source.
    if site == "fanza" {
        crate::scrape::fanza::reset_blocked();
    }
    update_settings(&state, |s| {
        s.sources.insert(site, enabled);
    })
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Chooses the layout (`steam` or `ubiquity`).
#[tauri::command]
pub fn set_layout(state: State<'_, SharedState>, layout: String) -> Result<(), String> {
    let layout = settings::parse_layout(&layout)
        .ok_or_else(|| tr("settings.layout_invalid", &[]))?
        .to_string();
    update_settings(&state, |s| s.layout = layout)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MtoolStatus {
    pub path: Option<String>,
    /// `Tool\MTool.exe` still exists as a regular file.
    pub valid: bool,
}

#[tauri::command]
pub fn mtool_status(state: State<'_, SharedState>) -> MtoolStatus {
    let path = settings::load(&state.settings_dir).mtool_path;
    let valid = path
        .as_deref()
        .is_some_and(|p| crate::mtool::mtool_exe(std::path::Path::new(p)).is_some());
    MtoolStatus { path, valid }
}

/// Saves the MTool folder (must contain `Tool\MTool.exe`); `None` clears the setting.
#[tauri::command]
pub fn mtool_set_path(state: State<'_, SharedState>, path: Option<String>) -> Result<(), String> {
    let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(p) = &path
        && crate::mtool::mtool_exe(std::path::Path::new(p)).is_none()
    {
        return Err(tr("mtool.invalid", &[]));
    }
    update_settings(&state, |s| s.mtool_path = path)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocaleEmuStatus {
    pub path: Option<String>,
    /// `LEProc.exe`, `LoaderDll.dll`, `LocaleEmulator.dll` and `LECommonLibrary.dll` still exist as
    /// regular files.
    pub valid: bool,
    /// Only `LECommonLibrary.dll` is missing (only the 2.5.0.1 update zip was extracted).
    pub missing_common: bool,
}

#[tauri::command]
pub fn locale_emu_status(state: State<'_, SharedState>) -> LocaleEmuStatus {
    let path = settings::load(&state.settings_dir).locale_emu_path;
    let valid = path
        .as_deref()
        .is_some_and(|p| crate::locale_emu::le_exe(std::path::Path::new(p)).is_some());
    let missing_common = path
        .as_deref()
        .is_some_and(|p| crate::locale_emu::missing_common(std::path::Path::new(p)));
    LocaleEmuStatus {
        path,
        valid,
        missing_common,
    }
}

/// Saves the Locale Emulator folder (must contain the three LE files); `None` clears the setting.
#[tauri::command]
pub fn locale_emu_set_path(
    state: State<'_, SharedState>,
    path: Option<String>,
) -> Result<(), String> {
    let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(p) = &path
        && !crate::locale_emu::settable(std::path::Path::new(p))
    {
        return Err(crate::locale_emu::invalid_message(std::path::Path::new(p)));
    }
    update_settings(&state, |s| s.locale_emu_path = path)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Opens the configured Locale Emulator folder in Explorer (so the user can run `LEInstaller.exe`
/// there themselves). Runs nothing in that folder.
#[tauri::command]
pub fn locale_emu_open_folder(state: State<'_, SharedState>) -> Result<(), String> {
    let path = settings::load(&state.settings_dir)
        .locale_emu_path
        .map(std::path::PathBuf::from)
        .filter(|p| crate::locale_emu::settable(p))
        .ok_or_else(|| tr("le.not_configured", &[]))?;
    crate::launch::open_folder(&path).map_err(|e| e.to_string())
}

/// Looks for Locale Emulator in the known locations; changes nothing.
#[tauri::command]
pub fn locale_emu_detect() -> Option<String> {
    crate::locale_emu::detect(&crate::locale_emu::default_candidates())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Chooses the tile shape (`portrait` or `square`).
#[tauri::command]
pub fn set_tile_shape(state: State<'_, SharedState>, shape: String) -> Result<(), String> {
    let shape = settings::parse_tile_shape(&shape)
        .ok_or_else(|| tr("settings.tile_shape_invalid", &[]))?
        .to_string();
    update_settings(&state, |s| s.tile_shape = shape)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Saves the stored filters and returns the cleaned-up list.
#[tauri::command]
pub fn set_saved_filters(
    state: State<'_, SharedState>,
    filters: Vec<settings::SavedFilter>,
) -> Result<Vec<settings::SavedFilter>, String> {
    let clean = settings::sanitize_filters(filters)?;
    let stored = clean.clone();
    update_settings(&state, |s| s.saved_filters = clean).map_err(|e| e.to_string())?;
    Ok(stored)
}

/// Looks for MTool in the known locations; changes nothing.
#[tauri::command]
pub fn mtool_detect() -> Option<String> {
    crate::mtool::detect(&crate::mtool::default_candidates())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Saves the interface language, adjusts the backend immediately and rebuilds the system tray menu.
#[tauri::command]
pub fn set_language(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    code: String,
) -> Result<(), String> {
    let lang = crate::i18n::Lang::from_code(&code);
    update_settings(&state, |s| s.language = Some(lang.code().to_string()))
        .map_err(|e| e.to_string())?;
    crate::i18n::set_current(lang);
    // Rebuild the stored 7-Zip error text in the new language and let the worker recompute (pause
    // reason).
    let settings = settings::load(&state.settings_dir);
    crate::import_commands::relocate_seven_zip(&state, &settings);
    state.import.wake();
    // A failed menu rebuild must not roll back the setting and backend language.
    if let Err(e) = crate::background::rebuild_tray_menu(&app) {
        eprintln!("systeemvak-menu bijwerken mislukt: {e}");
    }
    Ok(())
}

/// Switching libraries must not happen while the organizer (also "Add folder") is running.
pub(crate) fn ensure_organizer_idle(state: &AppState) -> Result<(), String> {
    if state
        .organizer_busy
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(tr("org.busy", &[]));
    }
    Ok(())
}

#[tauri::command]
pub async fn set_library_path(
    state: State<'_, SharedState>,
    path: String,
) -> Result<ScanReport, String> {
    blocking(&state, move |state| {
        crate::import_commands::ensure_import_idle(state)?;
        ensure_organizer_idle(state)?;
        clear_plan(state);
        let root = PathBuf::from(path);
        let mut lib = open_library(&root)?;
        let report = scan_unless_read_only(&mut lib)?;
        {
            // Check again under the library lock: the worker may have started in the meantime.
            let mut guard = lock(state)?;
            crate::import_commands::ensure_import_idle(state)?;
            ensure_organizer_idle(state)?;
            update_settings(state, |s| s.library_path = Some(root)).map_err(|e| e.to_string())?;
            *guard = Some(lib);
        }
        // Metadata jobs of the previous library expire.
        state.meta.clear();
        if let Ok(mut e) = state.open_error.lock() {
            *e = None;
        }
        Ok(report)
    })
    .await
}

#[tauri::command]
pub async fn rescan(state: State<'_, SharedState>) -> Result<ScanReport, String> {
    blocking(&state, |state| {
        ensure_organizer_idle(state)?;
        clear_plan(state);
        if lock(state)?.is_none() {
            reopen_from_settings(state)?;
        }
        with_lib(state, |lib| lib.rescan().map_err(|e| e.to_string()))
    })
    .await
}

#[tauri::command]
pub async fn rescan_full(state: State<'_, SharedState>) -> Result<ScanReport, String> {
    blocking(&state, |state| {
        ensure_organizer_idle(state)?;
        clear_plan(state);
        if lock(state)?.is_none() {
            reopen_from_settings(state)?;
        }
        with_lib(state, |lib| {
            lib.rescan_with(ScanMode::Full).map_err(|e| e.to_string())
        })
    })
    .await
}

#[tauri::command]
pub async fn set_default_version(
    state: State<'_, SharedState>,
    game_id: i64,
    version_id: Option<i64>,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_lib(state, |lib| {
            lib.set_default_version(game_id, version_id)
                .map_err(|e| e.to_string())
        })
    })
    .await
}

/// Takes over the library lock from another PC and reopens the library as writable.
#[tauri::command]
pub async fn take_over_lock(state: State<'_, SharedState>) -> Result<(), String> {
    blocking(&state, |state| {
        crate::import_commands::ensure_import_idle(state)?;
        ensure_organizer_idle(state)?;
        clear_plan(state);
        let path = settings::load(&state.settings_dir)
            .library_path
            .ok_or_else(no_library)?;
        let lock_file = path.join(".launcher").join("lock");
        let previous = std::fs::read_to_string(&lock_file).ok();
        // Only overwrite if the library is really held by another host.
        let held_by_other = previous
            .as_deref()
            .map(str::trim)
            .is_some_and(|h| !h.is_empty() && h != host_name());
        if held_by_other {
            std::fs::write(&lock_file, host_name())
                .map_err(|e| tr("cmd.lock_takeover_failed", &[("error", &e.to_string())]))?;
        }
        let lib = match open_library(&path) {
            Ok(lib) => lib,
            Err(e) => {
                if held_by_other && let Some(old) = previous {
                    let _ = std::fs::write(&lock_file, old);
                }
                return Err(e);
            }
        };
        {
            let mut guard = lock(state)?;
            crate::import_commands::ensure_import_idle(state)?;
            *guard = Some(lib);
        }
        if let Ok(mut e) = state.open_error.lock() {
            *e = None;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn list_games(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
) -> Result<Vec<GameSummary>, String> {
    let games = blocking(&state, |state| {
        let mut guard = lock(state)?;
        match guard.as_mut() {
            Some(lib) => lib.games().map_err(|e| e.to_string()),
            None => games_without_library(open_error_of(state).as_deref()),
        }
    })
    .await?;
    // Only these covers may be loaded via the asset protocol.
    crate::scrape_commands::allow_assets(&app, games.iter().filter_map(|g| g.cover.clone()));
    Ok(games)
}

#[tauri::command]
pub async fn is_read_only(state: State<'_, SharedState>) -> Result<bool, String> {
    blocking(&state, |state| {
        let guard = lock(state)?;
        match guard.as_ref() {
            Some(lib) => Ok(lib.read_only()),
            None => match open_error_of(state) {
                Some(cause) => Err(missing_library_error(Some(&cause))),
                None => Ok(false),
            },
        }
    })
    .await
}

#[tauri::command]
pub async fn launch_version(
    app: tauri::AppHandle,
    state: State<'_, SharedState>,
    version_id: i64,
) -> Result<crate::play_commands::LaunchResult, String> {
    crate::play_commands::launch_command(app, &state, version_id).await
}

#[tauri::command]
pub async fn open_version_folder(
    state: State<'_, SharedState>,
    version_id: i64,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_lib(state, |lib| {
            let v = lib.version(version_id).map_err(|e| e.to_string())?;
            open_folder(Path::new(&v.path))
                .map_err(|e| tr("cmd.open_folder_failed", &[("error", &e.to_string())]))
        })
    })
    .await
}

#[tauri::command]
pub async fn set_launch_target(
    state: State<'_, SharedState>,
    version_id: i64,
    path: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_lib(state, |lib| {
            let v = lib.version(version_id).map_err(|e| e.to_string())?;
            let target = target_from_path(Path::new(&v.path), Path::new(&path))?;
            lib.set_launch_override(version_id, target)
                .map_err(|e| e.to_string())
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_view_never_contains_secret_values() {
        let s = Settings {
            sgdb_api_key: Some("GEHEIME-SLEUTEL".into()),
            bangumi_token: Some("GEHEIM-TOKEN".into()),
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings_view(s)).unwrap();
        assert!(!json.contains("GEHEIM"), "{json}");
        assert!(json.contains("\"hasSgdbKey\":true"));
        assert!(json.contains("\"hasBangumiToken\":true"));
        let none = serde_json::to_string(&settings_view(Settings::default())).unwrap();
        assert!(none.contains("\"hasSgdbKey\":false"));
    }

    #[test]
    fn settings_view_has_layout_fields() {
        let json = serde_json::to_string(&settings_view(Settings::default())).unwrap();
        assert!(json.contains("\"layout\":\"steam\""), "{json}");
        assert!(json.contains("\"tileShape\":\"portrait\""), "{json}");
        assert!(json.contains("\"savedFilters\":[]"), "{json}");
    }

    #[test]
    fn english_messages_for_commands() {
        use crate::i18n::{Lang, tr_in};
        assert_eq!(tr_in(Lang::En, "err.no_library", &[]), "No library set");
        assert_eq!(
            tr_in(
                Lang::En,
                "err.library_open_failed",
                &[("cause", "disk offline")]
            ),
            "Library could not be opened: disk offline"
        );
        assert_eq!(
            tr_in(Lang::Nl, "err.library_open_failed", &[("cause", "x")]),
            "Bibliotheek kon niet geopend worden: x"
        );
    }
    use std::fs;

    #[test]
    fn html_wordt_html_target() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("index.html");
        fs::write(&f, "x").unwrap();
        assert_eq!(
            target_from_path(dir.path(), &f).unwrap(),
            LaunchTarget::Html(f)
        );
    }

    #[test]
    fn exe_binnen_map_wordt_exe_target() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("bin").join("G [v1].exe");
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, "x").unwrap();
        assert_eq!(
            target_from_path(dir.path(), &f).unwrap(),
            LaunchTarget::Exe(f)
        );
    }

    #[test]
    fn niet_bestaand_bestand_of_map_is_fout() {
        let dir = tempfile::tempdir().unwrap();
        assert!(target_from_path(dir.path(), &dir.path().join("weg.exe")).is_err());
        assert!(target_from_path(dir.path(), dir.path()).is_err());
    }

    #[test]
    fn read_only_bibliotheek_wordt_niet_gescand_en_mark_played_faalt_niet() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(".launcher")).unwrap();
        fs::write(root.path().join(".launcher").join("lock"), "ANDERE-PC").unwrap();
        let mut lib = Library::open(root.path(), "DEZE-PC").unwrap();
        assert!(lib.read_only());
        let r = scan_unless_read_only(&mut lib).unwrap();
        assert_eq!((r.added, r.removed, r.unchanged, r.rescanned), (0, 0, 0, 0));
        mark_played_best_effort(&mut lib, 1);
    }

    #[test]
    fn open_fout_wordt_gemeld_en_zonder_pad_is_lijst_leeg() {
        assert_eq!(
            missing_library_error(Some("schijf offline")),
            "Bibliotheek kon niet geopend worden: schijf offline"
        );
        assert_eq!(missing_library_error(None), no_library());
        assert_eq!(
            games_without_library(Some("x")).unwrap_err(),
            "Bibliotheek kon niet geopend worden: x"
        );
        assert!(games_without_library(None).unwrap().is_empty());
    }

    #[test]
    fn rescan_heropent_bewaarde_bibliotheek() {
        let settings_dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(
            settings_dir.path().to_path_buf(),
            None,
            Some("offline".to_string()),
        );
        // No path set: stays "No library set".
        assert_eq!(reopen_from_settings(&state).unwrap_err(), no_library());
        settings::save(
            settings_dir.path(),
            &Settings {
                library_path: Some(root.path().to_path_buf()),
                ..Default::default()
            },
        )
        .unwrap();
        reopen_from_settings(&state).unwrap();
        assert!(state.library.lock().unwrap().is_some());
        assert!(open_error_of(&state).is_none());
    }

    #[test]
    fn pad_buiten_map_is_fout() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let f = other.path().join("evil.exe");
        fs::write(&f, "x").unwrap();
        assert!(target_from_path(dir.path(), &f).is_err());
        let sneaky = dir.path().join("..").join("evil.exe");
        assert!(target_from_path(dir.path(), &sneaky).is_err());
    }
}
