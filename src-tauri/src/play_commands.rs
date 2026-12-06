//! Commands and background work for play time, save folders and attachments (phase 4).
//!
//! Mutex order, always: `AppState::library` -> `import.queue` -> `play.tracker` (never the
//! reverse). The tracker never holds its own lock during `SessionSink` calls, so the sink may take
//! the library lock. Never hold `library` while waiting for a process or a UAC prompt; long work
//! goes via `blocking`.
use crate::attachments::{
    self, AddDest, AddReport, Attachment, GameKey, LinkSuggestion, add_files, ancestors_clean_dir,
    collect_from_folder, game_attach_dir, game_dir_ok, in_game_docs, list_merged, pool_dir,
    resolve_open, suggest,
};
use crate::commands::{
    AppState, SharedState, blocking, lock, mark_played_best_effort, now_ts, with_lib,
};
use crate::fsops::{extended, is_within};
use crate::i18n::tr;
use crate::launch::{LaunchPlan, build_launch, launch, launch_tracked, open_document, open_folder};
use crate::library::{CommitOutcome, Layout, LibError, Library, SessionCommit};
use crate::locale_emu;
use crate::manifest::PlayWith;
use crate::manifest::SourceLink;
use crate::model::{Engine, LaunchTarget};
use crate::mtool::{self, RealSpawner, Spawner};
use crate::play::clock::POLL_SECS;
use crate::play::proc::WinProbe;
use crate::play::session::{SessionRecord, new_session_id};
use crate::play::tracker::{CommitResult, SessionSink, SessionView, Tracker};
use crate::saves::changed::{
    SaveProposals, ScanBudget, changed_since, dismiss_proposals, fallback_roots, load_proposals,
    needs_fallback, rank, store_proposals,
};
use crate::saves::is_real_dir;
use crate::saves::known::{KnownDirs, decode_dir, encode_dir};
use crate::saves::registry::{RegistryInfo, unity_player_prefs};
use crate::saves::resolve::{ResolveCtx, SaveCandidate, name_keys, resolve, unity_app_info};
use crate::scan::detect_engine;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};

/// Error message with a stable code prefix `[NOT_ORGANIZED]`: the frontend recognizes it
/// independent of language (`isNotOrganizedError`) and only shows the text after it.
fn not_organized() -> String {
    format!("{NOT_ORGANIZED_CODE} {}", tr("play.not_organized", &[]))
}
pub const NOT_ORGANIZED_CODE: &str = "[NOT_ORGANIZED]";
fn note_legacy() -> String {
    tr("play.note_legacy", &[])
}
fn note_html() -> String {
    tr("play.note_html", &[])
}
fn note_elevated() -> String {
    tr("play.note_elevated", &[])
}
fn playing() -> String {
    tr("play.playing", &[])
}
fn hint_not_found() -> String {
    tr("play.hint_not_found", &[])
}
fn hint_html() -> String {
    tr("play.hint_html", &[])
}

// ---------------------------------------------------------------------------------------------
// State

/// State of play time: the tracker, which library has already been recovered and running starts.
pub struct PlayState {
    pub tracker: Tracker,
    pub recovered_for: Mutex<Option<PathBuf>>,
    /// (library, game folder, version folder) of starts that are not in the tracker yet.
    launching: Mutex<Vec<(PathBuf, String, String)>>,
    /// Serializes read-modify-write of `save_proposals.json` (two save fallback threads, saving
    /// versus dismissing).
    proposals: Mutex<()>,
    /// Last known (game id, version id) per (library, game folder, version folder), for when the
    /// library lock is briefly busy.
    ids: Mutex<HashMap<SessionKey, SessionIds>>,
    epoch: Instant,
}

type SessionKey = (PathBuf, String, String);
/// (game id, version id).
type SessionIds = (Option<i64>, Option<i64>);

impl Default for PlayState {
    fn default() -> Self {
        PlayState {
            tracker: Tracker::new(),
            recovered_for: Mutex::new(None),
            launching: Mutex::new(Vec::new()),
            proposals: Mutex::new(()),
            ids: Mutex::new(HashMap::new()),
            epoch: Instant::now(),
        }
    }
}

impl PlayState {
    /// Saves a save proposal under the proposals lock.
    pub fn store_proposal(&self, lib: &Path, p: SaveProposals) -> std::io::Result<()> {
        let _g = self.proposals.lock().unwrap_or_else(|e| e.into_inner());
        store_proposals(lib, p)
    }

    /// Dismisses the proposal of a game under the proposals lock.
    pub fn dismiss_proposal(&self, lib: &Path, game_folder: &str) -> std::io::Result<()> {
        let _g = self.proposals.lock().unwrap_or_else(|e| e.into_inner());
        dismiss_proposals(lib, game_folder)
    }

    /// Moves the save proposal of a renamed game folder to the new name (under the slot).
    pub fn rename_proposal(&self, lib: &Path, from: &str, to: &str) -> std::io::Result<()> {
        let _g = self.proposals.lock().unwrap_or_else(|e| e.into_inner());
        crate::saves::changed::rename_proposals(lib, from, to)
    }

    /// Monotonic seconds since startup.
    pub fn mono(&self) -> u64 {
        self.epoch.elapsed().as_secs()
    }

    fn launching(&self) -> MutexGuard<'_, Vec<(PathBuf, String, String)>> {
        self.launching.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn begin_launch(
        &self,
        lib: &Path,
        game: &str,
        version: &str,
    ) -> Result<LaunchGuard<'_>, String> {
        let mut l = self.launching();
        let busy = l.iter().any(|(a, g, v)| {
            same_path(a, lib) && g.eq_ignore_ascii_case(game) && v.eq_ignore_ascii_case(version)
        });
        if busy || self.tracker.is_running(lib, game, version) {
            return Err(tr("play.already_running", &[]));
        }
        let key = (lib.to_path_buf(), game.to_string(), version.to_string());
        l.push(key.clone());
        Ok(LaunchGuard { play: self, key })
    }
}

/// Keeps track of a start until it is in the tracker; the organizer refuses while this is alive.
struct LaunchGuard<'a> {
    play: &'a PlayState,
    key: (PathBuf, String, String),
}

impl Drop for LaunchGuard<'_> {
    fn drop(&mut self) {
        let mut l = self.play.launching();
        if let Some(i) = l.iter().position(|k| *k == self.key) {
            l.remove(i);
        }
    }
}

/// The organizer must not run while a game is running (or just being started).
pub fn ensure_not_playing(state: &AppState) -> Result<(), String> {
    if state.play.tracker.any_active() || !state.play.launching().is_empty() {
        return Err(playing());
    }
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

// ---------------------------------------------------------------------------------------------
// Types across the boundary

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchResult {
    pub tracked: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaySessionView {
    #[serde(flatten)]
    pub view: SessionView,
    pub game_id: Option<i64>,
    pub version_id: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveInfo {
    pub override_path: Option<PathBuf>,
    pub override_raw: Option<String>,
    pub override_missing: bool,
    pub found: Vec<SaveCandidate>,
    pub registry: Option<RegistryInfo>,
    pub proposals: Option<SaveProposals>,
    pub hint: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionDetails {
    pub version_id: i64,
    pub folder: String,
    pub size_bytes: Option<u64>,
    pub playtime_secs: u64,
    pub added_at: i64,
    pub source_archive: Option<String>,
    /// The engine of this version can be opened with MTool.
    pub mtool_supported: bool,
    /// Locale Emulator is validly set and this version has an exe to start with.
    pub jp_locale_available: bool,
    /// The exe of this version is a 64-bit program (Locale Emulator then does not work).
    pub exe64bit: bool,
    /// The game looks Japanese (kana/CJK, RJ/VJ code, KiriKiri/AliceSoft or a `.le.config`).
    pub looks_japanese: bool,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HintsDismissed {
    pub jp_locale: bool,
    pub mtool: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDetails {
    pub title: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub developer: Option<String>,
    pub sources: Vec<SourceLink>,
    pub playtime_secs: u64,
    pub game_folder: Option<String>,
    pub manifest_error: bool,
    /// Default launch mode (`"mtool"` or `"jpLocale"`; absent = just start).
    pub play_with: Option<PlayWith>,
    /// Dismissed tips (`game.json` `hints`).
    pub hints_dismissed: HintsDismissed,
    pub versions: Vec<VersionDetails>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameAttachments {
    pub files: Vec<Attachment>,
    pub in_game: Vec<Attachment>,
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LooseAttachment {
    #[serde(flatten)]
    pub file: Attachment,
    pub suggestions: Vec<LinkSuggestion>,
}

// ---------------------------------------------------------------------------------------------
// Events

/// What the tracker sink reports outward; in production Tauri events, in tests a recorder.
pub trait PlayUi: Send + Sync {
    fn sessions(&self, views: Vec<PlaySessionView>);
    fn library_changed(&self);
    fn save_proposals(&self, game_folder: &str, game_id: i64);
}

struct AppPlayUi(AppHandle);

impl PlayUi for AppPlayUi {
    fn sessions(&self, views: Vec<PlaySessionView>) {
        let _ = self.0.emit("play-sessions", views);
    }
    fn library_changed(&self) {
        let _ = self.0.emit("library-changed", ());
    }
    fn save_proposals(&self, game_folder: &str, game_id: i64) {
        let _ = self.0.emit(
            "save-proposals",
            serde_json::json!({ "gameFolder": game_folder, "gameId": game_id }),
        );
    }
}

/// `try_lock` on the library; a poisoned lock is recovered. `None` = busy.
fn try_lock_lib(state: &AppState) -> Option<MutexGuard<'_, Option<Library>>> {
    match state.library.try_lock() {
        Ok(g) => Some(g),
        Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// Sessions with game and version ids. `wait == false` does not block on the library (for the
/// tracker thread, which must never wait on the lock): if it is busy, the ids come from the cache
/// of the last time they were known.
fn enrich(state: &AppState, views: Vec<SessionView>, wait: bool) -> Vec<PlaySessionView> {
    let guard: Option<MutexGuard<'_, Option<Library>>> = if wait {
        lock(state).ok()
    } else {
        try_lock_lib(state)
    };
    let acquired = guard.is_some();
    let lib = guard.as_ref().and_then(|g| g.as_ref());
    let mut cache = state.play.ids.lock().unwrap_or_else(|e| e.into_inner());
    let out = views
        .into_iter()
        .map(|view| {
            let key = (
                view.library.clone(),
                view.game_folder.clone(),
                view.version_folder.clone(),
            );
            let (game_id, version_id) = match lib {
                Some(l) if same_path(l.root(), &view.library) => {
                    let ids = (
                        l.game_id_by_folder(&view.game_folder).ok().flatten(),
                        l.version_id_by_folder(&view.game_folder, &view.version_folder)
                            .ok()
                            .flatten(),
                    );
                    cache.insert(key, ids);
                    ids
                }
                _ if !acquired => cache.get(&key).copied().unwrap_or((None, None)),
                _ => (None, None),
            };
            PlaySessionView {
                view,
                game_id,
                version_id,
            }
        })
        .collect::<Vec<_>>();
    if acquired {
        cache.retain(|k, _| {
            out.iter().any(|o| {
                o.view.library == k.0 && o.view.game_folder == k.1 && o.view.version_folder == k.2
            })
        });
    }
    out
}

fn emit_sessions(app: &AppHandle, state: &AppState) {
    let views = enrich(state, state.play.tracker.views(), true);
    let _ = app.emit("play-sessions", views);
}

fn emit_attachments_changed(app: &AppHandle) {
    let _ = app.emit("attachments-changed", ());
}

fn emit_library_changed(app: &AppHandle) {
    let _ = app.emit("library-changed", ());
}

// ---------------------------------------------------------------------------------------------
// Sink: recording sessions in the library

fn commit_record(state: &AppState, r: &SessionRecord, secs: u64) -> CommitResult {
    let busy = || CommitResult::Retry(tr("play.retry_organizer_busy", &[]));
    // Look before taking the lock: the organizer holds it for a long time.
    if state.organizer_busy.load(Ordering::SeqCst) {
        return busy();
    }
    let Ok(mut guard) = lock(state) else {
        return CommitResult::Retry(tr("play.retry_library_closed", &[]));
    };
    if state.organizer_busy.load(Ordering::SeqCst) {
        return busy();
    }
    let lib = match guard.as_mut() {
        Some(l) if same_path(l.root(), &r.library) => l,
        _ => return CommitResult::Retry(tr("play.retry_library_closed", &[])),
    };
    if lib.read_only() {
        return CommitResult::Retry(tr("play.retry_read_only", &[]));
    }
    let commit = SessionCommit {
        session_id: r.id.clone(),
        game_folder: r.game_folder.clone(),
        version_folder: r.version_folder.clone(),
        started_at: r.started_at,
        secs,
    };
    match lib.commit_session(&commit) {
        Ok(CommitOutcome::Applied | CommitOutcome::AlreadyApplied | CommitOutcome::VersionGone) => {
            CommitResult::Done
        }
        Err(LibError::Manifest(..)) => CommitResult::Retry(tr("play.retry_manifest", &[])),
        Err(LibError::ReadOnly) => CommitResult::Retry(tr("play.retry_read_only", &[])),
        Err(e) => CommitResult::Retry(e.to_string()),
    }
}

/// A library that was scanned before engine detection still knows `unknown`; then what is on disk
/// now counts.
pub fn effective_engine(db: Engine, version_root: &Path) -> Engine {
    if db == Engine::Unknown {
        detect_engine(version_root)
    } else {
        db
    }
}

/// After a successful commit: no save folder known -> look for changed folders and store them as a
/// proposal. Never sets an override itself.
fn after_session(
    state: &AppState,
    ui: &dyn PlayUi,
    r: &SessionRecord,
    known: &KnownDirs,
    budget: &ScanBudget,
) {
    struct Plan {
        game_id: i64,
        version_root: PathBuf,
        title: String,
        exe: Option<PathBuf>,
        candidates: Vec<SaveCandidate>,
        has_override: bool,
    }
    let plan = {
        let Ok(guard) = lock(state) else { return };
        let Some(lib) = guard.as_ref() else { return };
        if !same_path(lib.root(), &r.library) || lib.read_only() {
            return;
        }
        let Ok(Some(vid)) = lib.version_id_by_folder(&r.game_folder, &r.version_folder) else {
            return;
        };
        let Ok(Some(loc)) = lib.locate_version(vid) else {
            return;
        };
        let has_override = lib.save_override(loc.game_id).ok().flatten().is_some();
        let exe = match &loc.target {
            Some(LaunchTarget::Exe(p)) => Some(p.clone()),
            _ => None,
        };
        let candidates = resolve(&ResolveCtx {
            version_root: &loc.version_root,
            engine: effective_engine(loc.engine, &loc.version_root),
            title: &loc.title,
            exe: exe.as_deref(),
            known,
        });
        Plan {
            game_id: loc.game_id,
            version_root: loc.version_root,
            title: loc.title,
            exe,
            candidates,
            has_override,
        }
    };
    if !needs_fallback(plan.has_override, &plan.candidates) {
        return;
    }
    let roots = fallback_roots(known, &plan.version_root);
    let started = Instant::now();
    let scan = changed_since(&roots, r.started_at, budget, &|| {
        started.elapsed().as_millis() as u64
    });
    let truncated = scan.truncated;
    let dirs = rank(scan, &name_keys(&plan.title, plan.exe.as_deref()));
    if dirs.is_empty() {
        return;
    }
    let proposals = SaveProposals {
        game_folder: r.game_folder.clone(),
        session_started: r.started_at,
        found_at: now_ts(),
        dirs,
        truncated,
    };
    match state.play.store_proposal(&r.library, proposals) {
        Ok(()) => ui.save_proposals(&r.game_folder, plan.game_id),
        Err(e) => eprintln!("savevoorstel bewaren mislukt: {e}"),
    }
}

pub struct StateSink {
    state: SharedState,
    ui: Arc<dyn PlayUi>,
}

impl SessionSink for StateSink {
    fn commit(&self, r: &SessionRecord, secs: u64) -> CommitResult {
        let res = commit_record(&self.state, r, secs);
        if matches!(res, CommitResult::Done) {
            self.ui.library_changed();
        }
        res
    }

    fn ended(&self, r: &SessionRecord, _secs: u64) {
        let (state, ui, r) = (self.state.clone(), self.ui.clone(), r.clone());
        let spawned = std::thread::Builder::new()
            .name("save-fallback".into())
            .spawn(move || {
                if let Some(known) = KnownDirs::from_system() {
                    after_session(&state, &*ui, &r, &known, &ScanBudget::default());
                }
            });
        if let Err(e) = spawned {
            eprintln!("savevoorstel-thread starten mislukt: {e}");
        }
    }

    fn changed(&self, views: Vec<SessionView>) {
        // Comes from the tracker thread: never wait on the library lock.
        self.ui.sessions(enrich(&self.state, views, false));
    }
}

// ---------------------------------------------------------------------------------------------
// Tracker thread

fn round(state: &AppState, sink: &StateSink) {
    let now_mono = state.play.mono();
    let now_wall = now_ts();
    // Never wait on the library lock (the import holds it during placing + rescan): otherwise the
    // tracker skips polls and counts play time too low. Busy -> recover next round.
    let info = try_lock_lib(state).and_then(|g| {
        g.as_ref()
            .map(|l| (l.root().to_path_buf(), l.layout(), l.read_only()))
    });
    if let Some((root, Layout::Organized, false)) = info {
        let done = state
            .play
            .recovered_for
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|r| same_path(r, &root));
        if !done {
            state.play.tracker.recover(
                &root,
                now_mono,
                now_wall,
                &|| Box::new(WinProbe::without_job()),
                sink,
            );
            *state
                .play
                .recovered_for
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(root);
        }
    }
    state.play.tracker.tick(now_mono, now_wall, sink);
}

/// Starts the tracker thread: recovers once per opened library and ticks every `POLL_SECS`.
pub fn start(app: AppHandle, state: SharedState) {
    let sink = StateSink {
        state: state.clone(),
        ui: Arc::new(AppPlayUi(app)),
    };
    std::thread::Builder::new()
        .name("play-tracker".into())
        .spawn(move || {
            while !state.import.quitting.load(Ordering::SeqCst) {
                let res =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| round(&state, &sink)));
                if res.is_err() {
                    eprintln!("speeltijd-tracker: interne fout in ronde, hervat");
                }
                std::thread::sleep(Duration::from_secs(POLL_SECS));
            }
        })
        .expect("tracker-thread starten");
}

// ---------------------------------------------------------------------------------------------
// Starting

/// `Ok(())` if the start can be followed; otherwise the Dutch reason why not.
pub fn tracking_mode(layout: Layout, read_only: bool, target: &LaunchTarget) -> Result<(), String> {
    if layout != Layout::Organized || read_only {
        return Err(note_legacy());
    }
    match target {
        LaunchTarget::Html(_) => Err(note_html()),
        LaunchTarget::Exe(_) => Ok(()),
    }
}

#[allow(clippy::large_enum_variant)]
enum Prep<'a> {
    Untracked(String),
    Tracked {
        plan: LaunchPlan,
        exe: PathBuf,
        root: PathBuf,
        game_folder: String,
        version_folder: String,
        version_root: PathBuf,
        guard: LaunchGuard<'a>,
    },
}

/// How Play starts a version.
#[derive(Debug, PartialEq)]
enum StartKind {
    /// Just start, possibly with a short notice (fallback).
    Normal(Option<String>),
    /// Via `Tool\MTool.exe` in this folder.
    MTool(PathBuf),
    /// Via `LEProc.exe` in this folder (Japanese locale).
    JpLocale(PathBuf),
}

/// Decides how a regular Play click starts. If `playWith` is still there, but the engine (after a
/// new version) is no longer supported by MTool or the tool's folder is gone, it falls back to a
/// regular start with a short notice.
fn decide_start(
    play_with: Option<PlayWith>,
    supported: bool,
    is_exe: bool,
    mtool_dir: Option<PathBuf>,
    le_dir: Option<PathBuf>,
) -> StartKind {
    match play_with {
        None => StartKind::Normal(None),
        Some(PlayWith::Mtool) => {
            if !supported {
                return StartKind::Normal(Some(tr("mtool.unsupported_engine", &[])));
            }
            if !is_exe {
                return StartKind::Normal(None);
            }
            match mtool_dir {
                Some(d) => StartKind::MTool(d),
                None => StartKind::Normal(Some(tr("mtool.unavailable_fallback", &[]))),
            }
        }
        Some(PlayWith::JpLocale) => {
            if !is_exe {
                return StartKind::Normal(Some(tr("le.not_exe_fallback", &[])));
            }
            match le_dir {
                Some(d) => StartKind::JpLocale(d),
                None => StartKind::Normal(Some(tr("le.unavailable_fallback", &[]))),
            }
        }
    }
}

/// The configured MTool folder, only if `Tool\MTool.exe` is still there now.
fn valid_mtool_dir(state: &AppState) -> Option<PathBuf> {
    crate::settings::load(&state.settings_dir)
        .mtool_path
        .map(PathBuf::from)
        .filter(|p| mtool::mtool_exe(p).is_some())
}

/// The configured Locale Emulator folder, only if it is still valid now.
fn valid_le_dir(state: &AppState) -> Option<PathBuf> {
    crate::settings::load(&state.settings_dir)
        .locale_emu_path
        .map(PathBuf::from)
        .filter(|p| locale_emu::le_exe(p).is_some())
}

/// Is the configured LE folder there, but only `LECommonLibrary.dll` missing (LEInstaller.exe not
/// run yet / only the update zip)?
fn le_missing_common(state: &AppState) -> bool {
    crate::settings::load(&state.settings_dir)
        .locale_emu_path
        .is_some_and(|p| locale_emu::missing_common(Path::new(&p)))
}

fn plan_start(state: &AppState, version_id: i64) -> Result<StartKind, String> {
    let mtool_dir = valid_mtool_dir(state);
    let le_dir = valid_le_dir(state);
    with_lib(state, |lib| {
        let loc = lib
            .locate_version(version_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| tr("play.version_not_found", &[]))?;
        let play_with = lib.play_with(loc.game_id).ok().flatten();
        let supported = mtool::supported(effective_engine(loc.engine, &loc.version_root));
        let is_exe = matches!(loc.target, Some(LaunchTarget::Exe(_)));
        let kind = decide_start(play_with, supported, is_exe, mtool_dir, le_dir);
        if play_with == Some(PlayWith::JpLocale)
            && is_exe
            && matches!(kind, StartKind::Normal(_))
            && le_missing_common(state)
        {
            return Ok(StartKind::Normal(Some(tr(
                "le.missing_common_fallback",
                &[],
            ))));
        }
        // Locale Emulator only works with 32-bit games: just start a 64-bit exe.
        if let (StartKind::JpLocale(_), Some(LaunchTarget::Exe(exe))) = (&kind, &loc.target)
            && locale_emu::exe_is_64bit(exe)
        {
            return Ok(StartKind::Normal(Some(tr("le.exe_64bit_fallback", &[]))));
        }
        Ok(kind)
    })
}

pub fn do_launch(state: &AppState, version_id: i64) -> Result<LaunchResult, String> {
    match plan_start(state, version_id)? {
        StartKind::MTool(_) => do_launch_mtool(state, version_id, &RealSpawner),
        StartKind::JpLocale(_) => {
            do_launch_method(state, version_id, PlayWith::JpLocale, &RealSpawner)
        }
        StartKind::Normal(note) => {
            let mut r = do_launch_normal(state, version_id)?;
            if r.note.is_none() {
                r.note = note;
            }
            Ok(r)
        }
    }
}

/// Opens the game with MTool (see `do_launch_method`).
pub fn do_launch_mtool(
    state: &AppState,
    version_id: i64,
    sp: &dyn Spawner,
) -> Result<LaunchResult, String> {
    do_launch_method(state, version_id, PlayWith::Mtool, sp)
}

/// Opens the game with a helper tool: MTool (`Tool\MTool.exe <game-exe>`) or Locale Emulator
/// (`LEProc.exe <game-exe>`), and sets up a waiting session that links to the game process once it
/// appears under the version folder (max. 10 minutes; processes under the tool's folder never count
/// as the game).
pub fn do_launch_method(
    state: &AppState,
    version_id: i64,
    method: PlayWith,
    sp: &dyn Spawner,
) -> Result<LaunchResult, String> {
    let dir = match method {
        PlayWith::Mtool => valid_mtool_dir(state).ok_or_else(|| tr("mtool.not_configured", &[]))?,
        PlayWith::JpLocale => valid_le_dir(state).ok_or_else(|| {
            if le_missing_common(state) {
                tr("le.missing_common", &[])
            } else {
                tr("le.not_configured", &[])
            }
        })?,
    };
    let (exe, loc, root, tracked, guard) = with_lib(state, |lib| {
        let loc = lib
            .locate_version(version_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| tr("play.version_not_found", &[]))?;
        if method == PlayWith::Mtool
            && !mtool::supported(effective_engine(loc.engine, &loc.version_root))
        {
            return Err(tr("mtool.not_supported", &[]));
        }
        let (needs_exe, exe_missing) = match method {
            PlayWith::Mtool => ("mtool.needs_exe", "mtool.exe_missing"),
            PlayWith::JpLocale => ("le.needs_exe", "le.exe_missing"),
        };
        let Some(LaunchTarget::Exe(exe)) = loc.target.clone() else {
            return Err(tr(needs_exe, &[]));
        };
        if !exe.is_file() {
            return Err(tr(exe_missing, &[]));
        }
        if method == PlayWith::JpLocale && locale_emu::exe_is_64bit(&exe) {
            return Err(tr("le.exe_64bit", &[]));
        }
        let root = lib.root().to_path_buf();
        let tracked = lib.layout() == Layout::Organized && !lib.read_only();
        let guard = if tracked {
            Some(
                state
                    .play
                    .begin_launch(&root, &loc.game_folder, &loc.version_folder)?,
            )
        } else {
            None
        };
        Ok((exe, loc, root, tracked, guard))
    })?;
    // Without the library lock, like the regular start.
    match method {
        PlayWith::Mtool => mtool::start_with_mtool(sp, &dir, &exe)?,
        PlayWith::JpLocale => locale_emu::start_with_le(sp, &dir, &exe)?,
    };
    let result = if tracked {
        let now = now_ts();
        let rec = SessionRecord {
            id: new_session_id(&root, chrono::Local::now()),
            library: root.clone(),
            game_folder: loc.game_folder,
            version_folder: loc.version_folder,
            version_root: loc.version_root,
            exe: Some(exe),
            started_at: now,
            last_seen: now,
            counted_secs: 0,
            pids: Vec::new(),
            ended: false,
            elevated: false,
        };
        state.play.tracker.add_waiting(
            rec,
            Box::new(WinProbe::without_job()),
            state.play.mono(),
            Some(dir.clone()),
        );
        LaunchResult {
            tracked: true,
            note: Some(tr("mtool.waiting_note", &[])),
        }
    } else {
        LaunchResult {
            tracked: false,
            note: Some(note_legacy()),
        }
    };
    drop(guard);
    mark_played_in(state, &root, version_id);
    Ok(result)
}

fn do_launch_normal(state: &AppState, version_id: i64) -> Result<LaunchResult, String> {
    let prep = with_lib(state, |lib| {
        let v = lib.version(version_id).map_err(|e| e.to_string())?;
        let target = v.target.ok_or_else(|| tr("play.no_launch_target", &[]))?;
        let plan = build_launch(&target);
        if let Err(note) = tracking_mode(lib.layout(), lib.read_only(), &target) {
            launch(&plan).map_err(|e| tr("play.start_failed", &[("error", &e.to_string())]))?;
            mark_played_best_effort(lib, version_id);
            return Ok(Prep::Untracked(note));
        }
        let LaunchTarget::Exe(exe) = target else {
            return Err(tr("play.no_launch_target", &[]));
        };
        let loc = lib
            .locate_version(version_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| tr("play.version_not_found", &[]))?;
        let root = lib.root().to_path_buf();
        let guard = state
            .play
            .begin_launch(&root, &loc.game_folder, &loc.version_folder)?;
        Ok(Prep::Tracked {
            plan,
            exe,
            root,
            game_folder: loc.game_folder,
            version_folder: loc.version_folder,
            version_root: loc.version_root,
            guard,
        })
    })?;
    let (plan, exe, root, game_folder, version_folder, version_root, guard) = match prep {
        Prep::Untracked(note) => {
            return Ok(LaunchResult {
                tracked: false,
                note: Some(note.to_string()),
            });
        }
        Prep::Tracked {
            plan,
            exe,
            root,
            game_folder,
            version_folder,
            version_root,
            guard,
        } => (
            plan,
            exe,
            root,
            game_folder,
            version_folder,
            version_root,
            guard,
        ),
    };
    // Without the library lock: a UAC prompt can take long. `guard` keeps the organizer out.
    let spawned =
        launch_tracked(&plan).map_err(|e| tr("play.start_failed", &[("error", &e.to_string())]))?;
    let result = match spawned {
        None => LaunchResult {
            tracked: false,
            note: Some(note_html()),
        },
        Some(sp) => {
            let now = now_ts();
            let rec = SessionRecord {
                id: new_session_id(&root, chrono::Local::now()),
                library: root.clone(),
                game_folder,
                version_folder,
                version_root,
                exe: Some(exe),
                started_at: now,
                last_seen: now,
                counted_secs: 0,
                pids: sp.pids,
                ended: false,
                elevated: sp.elevated,
            };
            match state
                .play
                .tracker
                .add(rec, Box::new(sp.probe), state.play.mono())
            {
                Ok(()) => LaunchResult {
                    tracked: true,
                    note: sp.elevated.then(note_elevated),
                },
                Err(e) => LaunchResult {
                    tracked: false,
                    note: Some(tr("play.track_failed", &[("error", &e.to_string())])),
                },
            }
        }
    };
    drop(guard);
    mark_played_in(state, &root, version_id);
    Ok(result)
}

/// "Last played" only if the currently opened library is still the one of the start; after a
/// library switch `version_id` belongs to a different library.
fn mark_played_in(state: &AppState, root: &Path, version_id: i64) {
    let _ = with_lib(state, |lib| {
        if same_path(lib.root(), root) {
            mark_played_best_effort(lib, version_id);
        }
        Ok(())
    });
}

pub async fn launch_command(
    app: AppHandle,
    state: &State<'_, SharedState>,
    version_id: i64,
) -> Result<LaunchResult, String> {
    blocking(state, move |state| {
        let r = do_launch(state, version_id);
        emit_sessions(&app, state);
        r
    })
    .await
}

/// Opens the version once with the chosen launch mode (`"mtool"` or `"jpLocale"`); then waits for
/// the game process.
#[tauri::command]
pub async fn launch_with_method(
    app: AppHandle,
    state: State<'_, SharedState>,
    version_id: i64,
    method: PlayWith,
) -> Result<LaunchResult, String> {
    blocking(&state, move |state| {
        let r = do_launch_method(state, version_id, method, &RealSpawner);
        emit_sessions(&app, state);
        r
    })
    .await
}

/// Starts the version once normally, without using or changing the saved launch method.
#[tauri::command]
pub async fn launch_normal(
    app: AppHandle,
    state: State<'_, SharedState>,
    version_id: i64,
) -> Result<LaunchResult, String> {
    blocking(&state, move |state| {
        let r = do_launch_normal(state, version_id);
        emit_sessions(&app, state);
        r
    })
    .await
}

/// Opens the version with MTool; thin wrapper around `launch_with_method`.
#[tauri::command]
pub async fn launch_with_mtool(
    app: AppHandle,
    state: State<'_, SharedState>,
    version_id: i64,
) -> Result<LaunchResult, String> {
    launch_with_method(app, state, version_id, PlayWith::Mtool).await
}

/// Stops waiting for a session started with MTool or Locale Emulator.
#[tauri::command]
pub async fn cancel_waiting_session(
    app: AppHandle,
    state: State<'_, SharedState>,
    session_id: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        state.play.tracker.cancel_waiting(&session_id)?;
        emit_sessions(&app, state);
        Ok(())
    })
    .await
}

/// Sets the default launch mode of a game: `"mtool"`, `"jpLocale"` or `"normal"`/`None`.
#[tauri::command]
pub async fn set_play_with(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    mode: Option<String>,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_organized(state, true, |lib| {
            lib.set_play_with(game_id, mode.as_deref())
                .map_err(|e| e.to_string())
        })
    })
    .await?;
    emit_library_changed(&app);
    Ok(())
}

/// Remembers for good that a tip (`"jpLocale"` or `"mtool"`) was dismissed (`game.json`).
#[tauri::command]
pub async fn dismiss_hint(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    hint: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_organized(state, true, |lib| {
            lib.dismiss_hint(game_id, &hint).map_err(|e| e.to_string())
        })
    })
    .await?;
    emit_library_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn play_sessions(state: State<'_, SharedState>) -> Result<Vec<PlaySessionView>, String> {
    // Via `blocking` (not the UI thread): waits for the library, so never empty ids if the lock can
    // be obtained.
    blocking(&state, |state| {
        Ok(enrich(state, state.play.tracker.views(), true))
    })
    .await
}

#[tauri::command]
pub async fn discard_session(
    app: AppHandle,
    state: State<'_, SharedState>,
    session_id: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        state.play.tracker.discard(&session_id)?;
        emit_sessions(&app, state);
        Ok(())
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Save folders

fn known_dirs() -> Result<KnownDirs, String> {
    KnownDirs::from_system().ok_or_else(|| tr("play.user_dirs_missing", &[]))
}

fn read_only_err() -> String {
    LibError::ReadOnly.to_string()
}

/// Read the library in the organized layout (also read-only).
fn with_organized<T>(
    state: &AppState,
    write: bool,
    f: impl FnOnce(&mut Library) -> Result<T, String>,
) -> Result<T, String> {
    with_lib(state, |lib| {
        if lib.layout() != Layout::Organized {
            return Err(not_organized());
        }
        if write && lib.read_only() {
            return Err(read_only_err());
        }
        f(lib)
    })
}

pub fn do_save_info(
    state: &AppState,
    version_id: i64,
    known: &KnownDirs,
) -> Result<SaveInfo, String> {
    let (loc, root, override_raw, proposals) = with_organized(state, false, |lib| {
        let loc = lib
            .locate_version(version_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| tr("play.version_not_found", &[]))?;
        let raw = lib.save_override(loc.game_id).ok().flatten();
        let root = lib.root().to_path_buf();
        let proposals = load_proposals(&root).ok().and_then(|all| {
            all.into_iter()
                .find(|p| p.game_folder.eq_ignore_ascii_case(&loc.game_folder))
        });
        Ok((loc, root, raw, proposals))
    })?;
    let _ = root;
    let override_path = override_raw
        .as_deref()
        .and_then(|raw| decode_dir(raw, &loc.version_root, known));
    let override_missing =
        override_raw.is_some() && !override_path.as_deref().is_some_and(is_real_dir);
    let exe = match &loc.target {
        Some(LaunchTarget::Exe(p)) => Some(p.as_path()),
        _ => None,
    };
    let engine = effective_engine(loc.engine, &loc.version_root);
    let found = resolve(&ResolveCtx {
        version_root: &loc.version_root,
        engine,
        title: &loc.title,
        exe,
        known,
    });
    let registry = (engine == Engine::Unity)
        .then(|| unity_app_info(&loc.version_root, exe))
        .flatten()
        .map(|(company, product)| unity_player_prefs(&company, &product));
    let hint = if engine == Engine::Html {
        Some(hint_html())
    } else if override_raw.is_none() && !found.iter().any(|c| c.exists) {
        Some(hint_not_found())
    } else {
        None
    };
    Ok(SaveInfo {
        override_path,
        override_raw,
        override_missing,
        found,
        registry,
        proposals,
        hint,
    })
}

/// May `p` be opened? Only the override, a found candidate or a proposal.
pub fn allowed_save_path(info: &SaveInfo, p: &Path) -> bool {
    info.override_path
        .iter()
        .chain(info.found.iter().map(|c| &c.path))
        .chain(
            info.proposals
                .iter()
                .flat_map(|pr| pr.dirs.iter().map(|d| &d.path)),
        )
        .any(|known| same_path(known, p))
}

pub fn do_open_save_dir(
    state: &AppState,
    version_id: i64,
    path: &str,
    known: &KnownDirs,
) -> Result<PathBuf, String> {
    let info = do_save_info(state, version_id, known)?;
    let p = PathBuf::from(path);
    if !allowed_save_path(&info, &p) {
        return Err(tr("play.folder_not_of_game", &[]));
    }
    if !is_real_dir(&p) {
        return Err(tr("play.folder_gone", &[]));
    }
    Ok(p)
}

#[tauri::command]
pub async fn save_info(state: State<'_, SharedState>, version_id: i64) -> Result<SaveInfo, String> {
    blocking(&state, move |state| {
        do_save_info(state, version_id, &known_dirs()?)
    })
    .await
}

#[tauri::command]
pub async fn open_save_dir(
    state: State<'_, SharedState>,
    version_id: i64,
    path: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        let p = do_open_save_dir(state, version_id, &path, &known_dirs()?)?;
        open_folder(&p).map_err(|e| tr("cmd.open_folder_failed", &[("error", &e.to_string())]))
    })
    .await
}

fn validate_override_dir(lib_root: &Path, p: &Path) -> Result<(), String> {
    if !p.is_absolute() || !is_real_dir(p) {
        return Err(tr("play.chosen_folder_missing", &[]));
    }
    // Not the library root, `common` or anything above it.
    if is_within(lib_root, p) || is_within(&lib_root.join("common"), p) {
        return Err(tr("play.choose_game_folder", &[]));
    }
    if is_within(p, &lib_root.join(".launcher")) {
        return Err(tr("play.not_save_folder", &[]));
    }
    Ok(())
}

pub fn do_set_save_override(
    state: &AppState,
    version_id: i64,
    path: Option<String>,
    known: &KnownDirs,
) -> Result<SaveInfo, String> {
    with_organized(state, true, |lib| {
        let loc = lib
            .locate_version(version_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| tr("play.version_not_found", &[]))?;
        match path {
            Some(p) => {
                let pb = PathBuf::from(p.trim());
                validate_override_dir(lib.root(), &pb)?;
                let encoded = encode_dir(&pb, Some(&loc.version_root), known);
                lib.set_save_override(loc.game_id, Some(encoded))
                    .map_err(|e| e.to_string())?;
                if let Err(e) = state.play.dismiss_proposal(lib.root(), &loc.game_folder) {
                    eprintln!("savevoorstellen wegklikken mislukt: {e}");
                }
            }
            None => lib
                .set_save_override(loc.game_id, None)
                .map_err(|e| e.to_string())?,
        }
        Ok(())
    })?;
    do_save_info(state, version_id, known)
}

#[tauri::command]
pub async fn set_save_override(
    app: AppHandle,
    state: State<'_, SharedState>,
    version_id: i64,
    path: Option<String>,
) -> Result<SaveInfo, String> {
    let info = blocking(&state, move |state| {
        do_set_save_override(state, version_id, path, &known_dirs()?)
    })
    .await?;
    emit_library_changed(&app);
    Ok(info)
}

#[tauri::command]
pub async fn dismiss_save_proposals(
    state: State<'_, SharedState>,
    version_id: i64,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_organized(state, true, |lib| {
            let loc = lib
                .locate_version(version_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| tr("play.version_not_found", &[]))?;
            state
                .play
                .dismiss_proposal(lib.root(), &loc.game_folder)
                .map_err(|e| e.to_string())
        })
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Game details

pub fn do_game_details(state: &AppState, game_id: i64) -> Result<GameDetails, String> {
    let le_valid = valid_le_dir(state).is_some();
    with_lib(state, |lib| {
        let game = lib
            .games()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|g| g.id == game_id)
            .ok_or_else(|| tr("play.game_not_found", &[]))?;
        let (manifest, manifest_error) = match lib.manifest_of(game_id) {
            Ok(m) => (m, false),
            Err(_) => (None, true),
        };
        let game_folder = lib
            .game_dir(game_id)
            .ok()
            .flatten()
            .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()));
        let versions = game
            .versions
            .iter()
            .map(|v| {
                let loc = lib.locate_version(v.id).ok().flatten();
                let engine = effective_engine(
                    v.engine,
                    loc.as_ref().map_or(v.path.as_path(), |l| &l.version_root),
                );
                let mtool_supported = crate::mtool::supported(engine);
                let exe = match loc.as_ref().and_then(|l| l.target.as_ref()) {
                    Some(LaunchTarget::Exe(e)) => Some(e.as_path()),
                    _ => None,
                };
                let looks_japanese = locale_emu::looks_japanese(
                    &game.title,
                    game_folder.as_deref().unwrap_or_default(),
                    engine,
                    exe,
                );
                let exe64bit = exe.is_some_and(locale_emu::exe_is_64bit);
                let jp_locale_available = le_valid && exe.is_some() && !exe64bit;
                let folder = loc
                    .map(|l| l.version_folder)
                    .or_else(|| v.path.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                let mv = manifest.as_ref().and_then(|m| {
                    m.versions
                        .iter()
                        .find(|e| e.folder.eq_ignore_ascii_case(&folder))
                });
                VersionDetails {
                    version_id: v.id,
                    size_bytes: mv.and_then(|e| e.size_bytes),
                    source_archive: mv.and_then(|e| e.source_archive.clone()),
                    mtool_supported,
                    jp_locale_available,
                    exe64bit,
                    looks_japanese,
                    folder,
                    playtime_secs: v.playtime_secs,
                    added_at: v.added_at,
                }
            })
            .collect();
        Ok(GameDetails {
            title: game.title,
            description: manifest.as_ref().and_then(|m| m.description.clone()),
            tags: manifest
                .as_ref()
                .map(|m| m.tags.clone())
                .unwrap_or_default(),
            developer: manifest.as_ref().and_then(|m| m.developer.clone()),
            sources: manifest
                .as_ref()
                .map(|m| m.sources.clone())
                .unwrap_or_default(),
            playtime_secs: game.playtime_secs,
            game_folder,
            manifest_error,
            play_with: manifest.as_ref().and_then(|m| m.play_with),
            hints_dismissed: manifest
                .as_ref()
                .and_then(|m| m.hints.as_ref())
                .map(|h| HintsDismissed {
                    jp_locale: h.jp_locale_dismissed,
                    mtool: h.mtool_dismissed,
                })
                .unwrap_or_default(),
            versions,
        })
    })
}

#[tauri::command]
pub async fn game_details(
    state: State<'_, SharedState>,
    game_id: i64,
) -> Result<GameDetails, String> {
    blocking(&state, move |state| do_game_details(state, game_id)).await
}

#[tauri::command]
pub async fn set_game_title(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    title: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_organized(state, true, |lib| {
            lib.set_title(game_id, &title).map_err(|e| e.to_string())
        })
    })
    .await?;
    emit_library_changed(&app);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Attachments

fn game_dir_of(lib: &Library, game_id: i64) -> Result<PathBuf, String> {
    lib.game_dir(game_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| tr("play.game_not_found", &[]))
}

fn game_keys(lib: &Library) -> Result<Vec<GameKey>, String> {
    Ok(lib
        .games()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|g| {
            let dir = lib.game_dir(g.id).ok().flatten()?;
            Some(GameKey {
                game_id: g.id,
                folder: dir.file_name()?.to_string_lossy().into_owned(),
                title: g.title,
            })
        })
        .collect())
}

fn io_err(e: std::io::Error) -> String {
    e.to_string()
}

pub fn do_list_attachments(state: &AppState, game_id: i64) -> Result<GameAttachments, String> {
    with_organized(state, false, |lib| {
        let dir = game_dir_of(lib, game_id)?;
        let attach = game_attach_dir(&dir);
        let files = list_merged(&attach).map_err(io_err)?;
        let mut in_game = Vec::new();
        if let Some(g) = lib
            .games()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|g| g.id == game_id)
        {
            for v in &g.versions {
                in_game.extend(in_game_docs(&v.path));
            }
        }
        Ok(GameAttachments {
            files,
            in_game,
            folder: Some(attach),
        })
    })
}

#[tauri::command]
pub async fn list_attachments(
    state: State<'_, SharedState>,
    game_id: i64,
) -> Result<GameAttachments, String> {
    blocking(&state, move |state| do_list_attachments(state, game_id)).await
}

pub fn do_loose_attachments(state: &AppState) -> Result<Vec<LooseAttachment>, String> {
    with_organized(state, false, |lib| {
        let keys = game_keys(lib)?;
        let files = list_merged(&pool_dir(lib.root())).map_err(io_err)?;
        Ok(files
            .into_iter()
            .map(|f| LooseAttachment {
                suggestions: suggest(&f.name, &keys),
                file: f,
            })
            .collect())
    })
}

#[tauri::command]
pub async fn loose_attachments(
    state: State<'_, SharedState>,
) -> Result<Vec<LooseAttachment>, String> {
    blocking(&state, do_loose_attachments).await
}

pub fn do_add_attachments(
    state: &AppState,
    paths: Vec<String>,
    game_id: Option<i64>,
) -> Result<AddReport, String> {
    with_organized(state, true, |lib| {
        let keys = game_keys(lib)?;
        let sources: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let root = lib.root().to_path_buf();
        let dir_of = |id: i64| lib.game_dir(id).ok().flatten();
        Ok(match game_id {
            Some(id) => {
                let dir = game_dir_of(lib, id)?;
                add_files(
                    &root,
                    &sources,
                    AddDest::Game {
                        game_id: id,
                        game_dir: &dir,
                    },
                    &keys,
                    &dir_of,
                )
            }
            // Explicit "Loose attachments": stays loose, even if the name points to a game.
            None => add_files(&root, &sources, AddDest::Loose, &keys, &dir_of),
        })
    })
}

pub fn do_add_attachments_from_folder(state: &AppState, path: &str) -> Result<AddReport, String> {
    with_organized(state, true, |lib| {
        let files = collect_from_folder(Path::new(path)).map_err(io_err)?;
        let keys = game_keys(lib)?;
        let root = lib.root().to_path_buf();
        let dir_of = |id: i64| lib.game_dir(id).ok().flatten();
        Ok(add_files(&root, &files, AddDest::Pool, &keys, &dir_of))
    })
}

#[tauri::command]
pub async fn add_attachments(
    app: AppHandle,
    state: State<'_, SharedState>,
    paths: Vec<String>,
    game_id: Option<i64>,
) -> Result<AddReport, String> {
    let r = blocking(&state, move |state| {
        do_add_attachments(state, paths, game_id)
    })
    .await?;
    emit_attachments_changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn add_attachments_from_folder(
    app: AppHandle,
    state: State<'_, SharedState>,
    path: String,
) -> Result<AddReport, String> {
    let r = blocking(&state, move |state| {
        do_add_attachments_from_folder(state, &path)
    })
    .await?;
    emit_attachments_changed(&app);
    Ok(r)
}

#[tauri::command]
pub async fn link_attachment(
    app: AppHandle,
    state: State<'_, SharedState>,
    rel: String,
    game_id: i64,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_organized(state, true, |lib| {
            let dir = game_dir_of(lib, game_id)?;
            attachments::link(lib.root(), &rel, &dir)
                .map(|_| ())
                .map_err(io_err)
        })
    })
    .await?;
    emit_attachments_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn unlink_attachment(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    rel: String,
) -> Result<(), String> {
    blocking(&state, move |state| {
        with_organized(state, true, |lib| {
            let dir = game_dir_of(lib, game_id)?;
            attachments::unlink(lib.root(), &dir, &rel)
                .map(|_| ())
                .map_err(io_err)
        })
    })
    .await?;
    emit_attachments_changed(&app);
    Ok(())
}

fn do_resolve_open(state: &AppState, path: &str) -> Result<PathBuf, String> {
    with_organized(state, false, |lib| {
        let roots: Vec<PathBuf> = lib
            .games()
            .map_err(|e| e.to_string())?
            .iter()
            .flat_map(|g| g.versions.iter().map(|v| v.path.clone()))
            .collect();
        resolve_open(lib.root(), Path::new(path), &roots)
    })
}

#[tauri::command]
pub async fn open_attachment(state: State<'_, SharedState>, path: String) -> Result<(), String> {
    blocking(&state, move |state| {
        let p = do_resolve_open(state, &path)?;
        open_document(&p).map_err(|e| tr("play.open_failed", &[("error", &e.to_string())]))
    })
    .await
}

fn do_attachments_folder(state: &AppState, game_id: Option<i64>) -> Result<PathBuf, String> {
    // Opening is also allowed read-only if the folder already exists; only creating needs write
    // permission.
    with_organized(state, false, |lib| {
        let junction = || tr("play.folder_link", &[]);
        let root = lib.root().to_path_buf();
        let dir = match game_id {
            Some(id) => {
                let game_dir = game_dir_of(lib, id)?;
                if !game_dir_ok(&root, &game_dir) {
                    return Err(tr("play.game_not_safe", &[]));
                }
                game_attach_dir(&game_dir)
            }
            None => pool_dir(&root),
        };
        // Only under the library, and never via a junction (also not higher in the path).
        if !ancestors_clean_dir(&dir, &root) {
            return Err(junction());
        }
        if is_real_dir(&dir) {
            return Ok(dir);
        }
        // Only the old `_bijlagen` present: open that (renaming only happens on writing).
        if let Some(legacy) = attachments::attach_dirs(&dir)
            .into_iter()
            .skip(1)
            .find(|d| is_real_dir(d))
        {
            return Ok(legacy);
        }
        if lib.read_only() {
            return Err(tr("play.no_attachments_folder", &[]));
        }
        std::fs::create_dir_all(extended(&dir)).map_err(io_err)?;
        if !ancestors_clean_dir(&dir, &root) {
            return Err(junction());
        }
        Ok(dir)
    })
}

#[tauri::command]
pub async fn open_attachments_folder(
    state: State<'_, SharedState>,
    game_id: Option<i64>,
) -> Result<(), String> {
    blocking(&state, move |state| {
        let dir = do_attachments_folder(state, game_id)?;
        open_folder(&dir).map_err(|e| tr("cmd.open_folder_failed", &[("error", &e.to_string())]))
    })
    .await
}

// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_messages_for_play() {
        use crate::i18n::{Lang, tr_in};
        assert_eq!(
            tr_in(Lang::En, "play.playing", &[]),
            "Close your game first; the playtime is still being tracked"
        );
        assert_eq!(
            tr_in(Lang::En, "play.start_failed", &[("error", "x")]),
            "Starting failed: x"
        );
        assert!(not_organized().starts_with(NOT_ORGANIZED_CODE));
        assert!(not_organized().ends_with("Organiseer eerst de bibliotheek"));
    }
    use crate::commands::open_library;
    use crate::play::proc::FakeProbe;
    use crate::play::session::sample;
    use crate::saves::changed::ChangedDir;
    use crate::saves::resolve::SaveLocation;
    use std::fs;

    struct Fx {
        lib: tempfile::TempDir,
        _cfg: tempfile::TempDir,
        known_dir: tempfile::TempDir,
        state: AppState,
        version_id: i64,
        game_id: i64,
    }

    impl Fx {
        fn new() -> Fx {
            Fx::with_engine("unknown")
        }
        fn with_engine(engine: &str) -> Fx {
            let lib = tempfile::tempdir().unwrap();
            let cfg = tempfile::tempdir().unwrap();
            let known_dir = tempfile::tempdir().unwrap();
            let v = lib.path().join("common").join("G").join("1.0");
            fs::create_dir_all(v.join("game")).unwrap();
            if engine == "renPy" {
                fs::create_dir_all(v.join("renpy")).unwrap();
            }
            fs::write(v.join("G.exe"), "x").unwrap();
            fs::write(
                lib.path().join("common").join("G").join("game.json"),
                format!(
                    r#"{{"schema":1,"id":"abc","title":"G","versions":[{{"folder":"1.0","version":"1.0","label":null,"engine":"{engine}","addedAt":1}}],"addedAt":1}}"#
                ),
            )
            .unwrap();
            let mut l = open_library(lib.path()).unwrap();
            l.rescan().unwrap();
            let g = l.games().unwrap().remove(0);
            let (version_id, game_id) = (g.versions[0].id, g.id);
            let state = AppState::new(cfg.path().to_path_buf(), Some(l), None);
            Fx {
                lib,
                _cfg: cfg,
                known_dir,
                state,
                version_id,
                game_id,
            }
        }
        fn known(&self) -> KnownDirs {
            KnownDirs::under(self.known_dir.path())
        }
        fn version_root(&self) -> PathBuf {
            self.lib.path().join("common").join("G").join("1.0")
        }
        fn record(&self, id: &str) -> SessionRecord {
            let mut r = sample(id, self.lib.path());
            r.game_folder = "G".into();
            r.version_folder = "1.0".into();
            r
        }
    }

    /// A fake MTool folder (only an empty file, never executed) and configured.
    fn set_fake_mtool(fx: &Fx) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("Tool")).unwrap();
        fs::write(d.path().join("Tool").join("MTool.exe"), "x").unwrap();
        let path = d.path().to_path_buf();
        let text = path.to_string_lossy().into_owned();
        crate::commands::update_settings(&fx.state, |s| s.mtool_path = Some(text)).unwrap();
        (d, path)
    }

    /// A fake LE folder (four empty files, never executed) and configured.
    fn set_fake_le(fx: &Fx) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        for f in locale_emu::REQUIRED {
            fs::write(d.path().join(f), "x").unwrap();
        }
        let path = d.path().to_path_buf();
        let text = path.to_string_lossy().into_owned();
        crate::commands::update_settings(&fx.state, |s| s.locale_emu_path = Some(text)).unwrap();
        (d, path)
    }

    #[derive(Default)]
    struct FakeSpawner {
        calls: std::cell::RefCell<Vec<(PathBuf, Vec<std::ffi::OsString>)>>,
        cwds: std::cell::RefCell<Vec<PathBuf>>,
    }
    impl Spawner for FakeSpawner {
        fn spawn(
            &self,
            exe: &Path,
            args: &[std::ffi::OsString],
            cwd: &Path,
        ) -> std::io::Result<u32> {
            self.cwds.borrow_mut().push(cwd.to_path_buf());
            self.calls
                .borrow_mut()
                .push((exe.to_path_buf(), args.to_vec()));
            Ok(4242)
        }
    }

    #[test]
    fn mtool_start_tracks_a_waiting_session() {
        let fx = Fx::with_engine("renPy");
        let (_m, mdir) = set_fake_mtool(&fx);
        let sp = FakeSpawner::default();
        let r = do_launch_mtool(&fx.state, fx.version_id, &sp).unwrap();
        assert!(r.tracked);
        let calls = sp.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, mdir.join("Tool").join("MTool.exe"));
        assert_eq!(
            calls[0].1,
            vec![fx.version_root().join("G.exe").into_os_string()]
        );
        let views = fx.state.play.tracker.views();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].state, crate::play::tracker::SessionState::Waiting);
        // No session file as long as there is no process.
        assert!(
            crate::play::session::load_sessions(fx.lib.path())
                .unwrap()
                .0
                .is_empty()
        );
    }

    #[test]
    fn mtool_refused_when_already_running() {
        let fx = Fx::with_engine("renPy");
        let _m = set_fake_mtool(&fx);
        let probe = FakeProbe::default();
        *probe.job.lock().unwrap() = Some(1);
        fx.state
            .play
            .tracker
            .add(fx.record("20261201-101500-00af"), Box::new(probe), 0)
            .unwrap();
        let sp = FakeSpawner::default();
        let err = do_launch_mtool(&fx.state, fx.version_id, &sp).unwrap_err();
        assert!(err.contains("draait al"), "{err}");
        assert!(sp.calls.borrow().is_empty());
        // Also a waiting session blocks a second start.
        let fx = Fx::with_engine("renPy");
        let _m = set_fake_mtool(&fx);
        let sp = FakeSpawner::default();
        do_launch_mtool(&fx.state, fx.version_id, &sp).unwrap();
        assert!(do_launch_mtool(&fx.state, fx.version_id, &sp).is_err());
        assert_eq!(sp.calls.borrow().len(), 1);
    }

    #[test]
    fn cancelling_a_waiting_session_allows_play_and_organizer() {
        let fx = Fx::with_engine("renPy");
        let _m = set_fake_mtool(&fx);
        let sp = FakeSpawner::default();
        do_launch_mtool(&fx.state, fx.version_id, &sp).unwrap();
        assert!(ensure_not_playing(&fx.state).is_err());
        assert!(do_launch_mtool(&fx.state, fx.version_id, &sp).is_err());
        let id = fx.state.play.tracker.views()[0].id.clone();
        fx.state.play.tracker.cancel_waiting(&id).unwrap();
        assert!(ensure_not_playing(&fx.state).is_ok());
        do_launch_mtool(&fx.state, fx.version_id, &sp).unwrap();
        assert_eq!(sp.calls.borrow().len(), 2);
    }

    #[test]
    fn mtool_missing_game_exe_is_an_error_without_waiting_session() {
        let fx = Fx::with_engine("renPy");
        let _m = set_fake_mtool(&fx);
        fs::remove_file(fx.version_root().join("G.exe")).unwrap();
        let sp = FakeSpawner::default();
        assert!(do_launch_mtool(&fx.state, fx.version_id, &sp).is_err());
        assert!(sp.calls.borrow().is_empty());
        assert!(fx.state.play.tracker.views().is_empty());
    }

    #[test]
    fn mtool_refused_for_unsupported_engine_or_missing_folder() {
        let fx = Fx::new();
        let _m = set_fake_mtool(&fx);
        let sp = FakeSpawner::default();
        assert!(do_launch_mtool(&fx.state, fx.version_id, &sp).is_err());
        let fx = Fx::with_engine("renPy");
        assert!(do_launch_mtool(&fx.state, fx.version_id, &sp).is_err());
        assert!(sp.calls.borrow().is_empty());
    }

    #[test]
    fn unsupported_engine_falls_back_to_normal() {
        let m = || Some(PathBuf::from("m"));
        let mt = Some(PlayWith::Mtool);
        // Supported + exe + valid folder: MTool.
        assert_eq!(
            decide_start(mt, true, true, m(), None),
            StartKind::MTool(PathBuf::from("m"))
        );
        // Engine changed to something unsupported: just start with a notice.
        match decide_start(mt, false, true, m(), None) {
            StartKind::Normal(Some(note)) => assert!(note.contains("MTool")),
            other => panic!("{other:?}"),
        }
        // MTool folder gone: also fallback with notice.
        assert!(matches!(
            decide_start(mt, true, true, None, None),
            StartKind::Normal(Some(_))
        ));
        // Without playWith: plain, without notice.
        assert_eq!(
            decide_start(None, true, true, m(), m()),
            StartKind::Normal(None)
        );
        // Same choice via the real library: engine unknown + playWith mtool.
        let fx = Fx::new();
        let _m = set_fake_mtool(&fx);
        with_lib(&fx.state, |lib| {
            lib.set_play_with(fx.game_id, Some("mtool"))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(matches!(
            plan_start(&fx.state, fx.version_id).unwrap(),
            StartKind::Normal(Some(_))
        ));
        let fx = Fx::with_engine("renPy");
        let (_m, mdir) = set_fake_mtool(&fx);
        with_lib(&fx.state, |lib| {
            lib.set_play_with(fx.game_id, Some("mtool"))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(
            plan_start(&fx.state, fx.version_id).unwrap(),
            StartKind::MTool(mdir)
        );
    }

    #[test]
    fn play_with_jp_falls_back_when_le_missing() {
        let le = || Some(PathBuf::from("le"));
        let jp = Some(PlayWith::JpLocale);
        // Valid folder + exe: Locale Emulator, also for an engine MTool does not support.
        assert_eq!(
            decide_start(jp, false, true, None, le()),
            StartKind::JpLocale(PathBuf::from("le"))
        );
        // Folder missing: just start with a notice about Locale Emulator.
        match decide_start(jp, true, true, None, None) {
            StartKind::Normal(Some(note)) => assert!(note.contains("Locale Emulator"), "{note}"),
            other => panic!("{other:?}"),
        }
        // No exe (browser game): just start, with a notice.
        match decide_start(jp, true, false, None, le()) {
            StartKind::Normal(Some(note)) => assert!(note.contains("exe"), "{note}"),
            other => panic!("{other:?}"),
        }
        // Via the real library and settings.
        let fx = Fx::new();
        with_lib(&fx.state, |lib| {
            lib.set_play_with(fx.game_id, Some("jpLocale"))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(matches!(
            plan_start(&fx.state, fx.version_id).unwrap(),
            StartKind::Normal(Some(_))
        ));
        let (_l, ldir) = set_fake_le(&fx);
        assert_eq!(
            plan_start(&fx.state, fx.version_id).unwrap(),
            StartKind::JpLocale(ldir.clone())
        );
        // An incomplete folder no longer counts: back to just starting.
        fs::remove_file(ldir.join("LoaderDll.dll")).unwrap();
        assert!(matches!(
            plan_start(&fx.state, fx.version_id).unwrap(),
            StartKind::Normal(Some(_))
        ));
    }

    #[test]
    fn jp_locale_start_runs_leproc_with_one_arg_and_tracks_a_waiting_session() {
        let fx = Fx::new();
        let (_l, ldir) = set_fake_le(&fx);
        let sp = FakeSpawner::default();
        let r = do_launch_method(&fx.state, fx.version_id, PlayWith::JpLocale, &sp).unwrap();
        assert!(r.tracked);
        let exe = fx.version_root().join("G.exe");
        let calls = sp.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, ldir.join("LEProc.exe"));
        assert_eq!(calls[0].1, vec![exe.into_os_string()]);
        assert_eq!(sp.cwds.borrow()[0], fx.version_root());
        let views = fx.state.play.tracker.views();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].state, crate::play::tracker::SessionState::Waiting);
        // A second start while waiting is refused.
        assert!(do_launch_method(&fx.state, fx.version_id, PlayWith::JpLocale, &sp).is_err());
        assert_eq!(sp.calls.borrow().len(), 1);
    }

    #[test]
    fn jp_locale_refused_without_le_or_exe() {
        let fx = Fx::new();
        let sp = FakeSpawner::default();
        assert!(do_launch_method(&fx.state, fx.version_id, PlayWith::JpLocale, &sp).is_err());
        let _l = set_fake_le(&fx);
        fs::remove_file(fx.version_root().join("G.exe")).unwrap();
        assert!(do_launch_method(&fx.state, fx.version_id, PlayWith::JpLocale, &sp).is_err());
        assert!(sp.calls.borrow().is_empty());
        assert!(fx.state.play.tracker.views().is_empty());
    }

    #[test]
    fn game_details_report_jp_locale_and_looks_japanese() {
        let fx = Fx::new();
        let d = do_game_details(&fx.state, fx.game_id).unwrap();
        assert!(!d.versions[0].jp_locale_available);
        assert!(!d.versions[0].looks_japanese);
        let _l = set_fake_le(&fx);
        fs::write(fx.version_root().join("G.exe.le.config"), "<x/>").unwrap();
        let d = do_game_details(&fx.state, fx.game_id).unwrap();
        assert!(d.versions[0].jp_locale_available);
        assert!(d.versions[0].looks_japanese);
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["versions"][0]["jpLocaleAvailable"], true);
        assert_eq!(v["versions"][0]["looksJapanese"], true);
    }

    /// Minimal 64-bit PE header (machine type x64).
    fn pe64() -> Vec<u8> {
        let mut b = vec![0u8; 0x86];
        b[..2].copy_from_slice(b"MZ");
        b[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        b
    }

    #[test]
    fn jp_locale_refuses_a_64bit_exe() {
        let fx = Fx::new();
        let _l = set_fake_le(&fx);
        fs::write(fx.version_root().join("G.exe"), pe64()).unwrap();
        let sp = FakeSpawner::default();
        let e = do_launch_method(&fx.state, fx.version_id, PlayWith::JpLocale, &sp).unwrap_err();
        assert_eq!(e, tr("le.exe_64bit", &[]));
        assert!(sp.calls.borrow().is_empty());
        assert!(fx.state.play.tracker.views().is_empty());
    }

    #[test]
    fn stored_jp_locale_on_a_64bit_exe_starts_normally_with_a_note() {
        let fx = Fx::new();
        let _l = set_fake_le(&fx);
        with_lib(&fx.state, |lib| {
            lib.set_play_with(fx.game_id, Some("jpLocale"))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        fs::write(fx.version_root().join("G.exe"), pe64()).unwrap();
        match plan_start(&fx.state, fx.version_id).unwrap() {
            StartKind::Normal(Some(n)) => assert_eq!(n, tr("le.exe_64bit_fallback", &[])),
            other => panic!("verwacht gewone start met melding, kreeg {other:?}"),
        }
    }

    #[test]
    fn le_without_common_library_points_to_leinstaller() {
        let fx = Fx::new();
        let (_l, ldir) = set_fake_le(&fx);
        fs::remove_file(ldir.join("LECommonLibrary.dll")).unwrap();
        let sp = FakeSpawner::default();
        let e = do_launch_method(&fx.state, fx.version_id, PlayWith::JpLocale, &sp).unwrap_err();
        assert_eq!(e, tr("le.missing_common", &[]));
        assert!(sp.calls.borrow().is_empty());
        with_lib(&fx.state, |lib| {
            lib.set_play_with(fx.game_id, Some("jpLocale"))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        match plan_start(&fx.state, fx.version_id).unwrap() {
            StartKind::Normal(Some(n)) => assert_eq!(n, tr("le.missing_common_fallback", &[])),
            other => panic!("verwacht gewone start met melding, kreeg {other:?}"),
        }
    }

    #[test]
    fn game_details_report_a_64bit_exe() {
        let fx = Fx::new();
        let _l = set_fake_le(&fx);
        let d = do_game_details(&fx.state, fx.game_id).unwrap();
        assert!(!d.versions[0].exe64bit);
        fs::write(fx.version_root().join("G.exe"), pe64()).unwrap();
        let d = do_game_details(&fx.state, fx.game_id).unwrap();
        assert!(d.versions[0].exe64bit);
        assert!(!d.versions[0].jp_locale_available);
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["versions"][0]["exe64bit"], true);
    }

    #[test]
    fn game_details_expose_dismissed_hints() {
        let fx = Fx::new();
        let v = serde_json::to_value(do_game_details(&fx.state, fx.game_id).unwrap()).unwrap();
        assert_eq!(v["hintsDismissed"]["jpLocale"], false);
        assert_eq!(v["hintsDismissed"]["mtool"], false);
        with_lib(&fx.state, |lib| {
            lib.dismiss_hint(fx.game_id, "jpLocale")
                .map_err(|e| e.to_string())
        })
        .unwrap();
        let v = serde_json::to_value(do_game_details(&fx.state, fx.game_id).unwrap()).unwrap();
        assert_eq!(v["hintsDismissed"]["jpLocale"], true);
        assert_eq!(v["hintsDismissed"]["mtool"], false);
    }

    fn reason(r: CommitResult) -> Option<String> {
        match r {
            CommitResult::Done => None,
            CommitResult::Retry(s) => Some(s),
        }
    }

    #[test]
    fn launch_result_untracked_for_html_and_legacy() {
        let exe = LaunchTarget::Exe(PathBuf::from("a.exe"));
        let html = LaunchTarget::Html(PathBuf::from("a.html"));
        assert_eq!(tracking_mode(Layout::Organized, false, &exe), Ok(()));
        assert!(
            tracking_mode(Layout::Organized, false, &html)
                .unwrap_err()
                .contains("browsergames")
        );
        assert!(
            tracking_mode(Layout::Legacy, false, &exe)
                .unwrap_err()
                .contains("georganiseerde")
        );
        assert!(
            tracking_mode(Layout::Organized, true, &exe)
                .unwrap_err()
                .contains("schrijfbare")
        );
    }

    #[test]
    fn sink_commit_retry_reasons() {
        let fx = Fx::new();
        let rec = fx.record("20261201-101500-00ab");
        // Organizer busy.
        fx.state.organizer_busy.store(true, Ordering::SeqCst);
        assert!(
            reason(commit_record(&fx.state, &rec, 120))
                .unwrap()
                .contains("Organizer")
        );
        fx.state.organizer_busy.store(false, Ordering::SeqCst);
        // Different library.
        let other = tempfile::tempdir().unwrap();
        let mut foreign = fx.record("20261201-101500-00ac");
        foreign.library = other.path().to_path_buf();
        assert!(reason(commit_record(&fx.state, &foreign, 120)).is_some());
        // Good session.
        assert!(reason(commit_record(&fx.state, &rec, 120)).is_none());
        let g = fx
            .state
            .library
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .games()
            .unwrap();
        assert_eq!(g[0].playtime_secs, 120);
        // Broken manifest.
        fs::write(
            fx.lib.path().join("common").join("G").join("game.json"),
            "{",
        )
        .unwrap();
        let bad = fx.record("20261201-101500-00ad");
        assert!(
            reason(commit_record(&fx.state, &bad, 60))
                .unwrap()
                .contains("beschadigd")
        );
    }

    #[test]
    fn organizer_refused_while_playing() {
        let fx = Fx::new();
        let rec = fx.record("20261201-101500-00ae");
        let probe = FakeProbe::default();
        *probe.job.lock().unwrap() = Some(1);
        fx.state.play.tracker.add(rec, Box::new(probe), 0).unwrap();
        let err = crate::organizer_commands::do_execute(&fx.state, "x", &mut |_| {}).unwrap_err();
        assert!(err.contains("game"), "{err}");
        assert!(!fx.state.organizer_busy.load(Ordering::SeqCst));
        assert!(ensure_not_playing(&fx.state).is_err());
    }

    #[test]
    fn open_save_dir_only_known_paths() {
        let fx = Fx::new();
        let known = fx.known_dir.path().join("saves");
        let other = fx.known_dir.path().join("elders");
        fs::create_dir_all(&known).unwrap();
        fs::create_dir_all(&other).unwrap();
        let info = SaveInfo {
            override_path: Some(known.clone()),
            override_raw: None,
            override_missing: false,
            found: vec![],
            registry: None,
            proposals: None,
            hint: None,
        };
        assert!(allowed_save_path(&info, &known));
        assert!(allowed_save_path(
            &info,
            &PathBuf::from(known.to_string_lossy().to_uppercase())
        ));
        assert!(!allowed_save_path(&info, &other));
    }

    #[test]
    fn set_save_override_validates() {
        let fx = Fx::new();
        let k = fx.known();
        let vid = fx.version_id;
        let missing = fx.version_root().join("game").join("nope");
        assert!(
            do_set_save_override(&fx.state, vid, Some(missing.to_string_lossy().into()), &k)
                .is_err()
        );
        assert!(
            do_set_save_override(
                &fx.state,
                vid,
                Some(fx.lib.path().to_string_lossy().into()),
                &k
            )
            .is_err()
        );
        let saves = fx.version_root().join("game").join("saves");
        fs::create_dir_all(&saves).unwrap();
        store_proposals(
            fx.lib.path(),
            SaveProposals {
                game_folder: "G".into(),
                session_started: 1,
                found_at: 2,
                dirs: vec![ChangedDir {
                    path: saves.clone(),
                    created: true,
                    modified: 3,
                    location: SaveLocation::InGame,
                    score: 1,
                    rel: String::new(),
                }],
                truncated: false,
            },
        )
        .unwrap();
        let info =
            do_set_save_override(&fx.state, vid, Some(saves.to_string_lossy().into()), &k).unwrap();
        assert_eq!(info.override_raw.as_deref(), Some(r"{versie}\game\saves"));
        assert!(info.proposals.is_none());
        assert!(load_proposals(fx.lib.path()).unwrap().is_empty());
        assert!(!info.override_missing);
        let _ = fx.game_id;
    }

    #[test]
    fn save_info_hint() {
        let fx = Fx::new();
        let k = fx.known();
        let info = do_save_info(&fx.state, fx.version_id, &k).unwrap();
        assert!(info.hint.unwrap().contains("speel één keer"));
        let saves = fx.version_root().join("game").join("saves");
        fs::create_dir_all(&saves).unwrap();
        let info = do_set_save_override(
            &fx.state,
            fx.version_id,
            Some(saves.to_string_lossy().into()),
            &k,
        )
        .unwrap();
        assert!(info.hint.is_none());
    }

    #[test]
    fn play_session_view_serializes_flat() {
        let fx = Fx::new();
        let rec = fx.record("20261201-101500-00af");
        let view = PlaySessionView {
            view: SessionView {
                id: rec.id.clone(),
                library: rec.library.clone(),
                game_folder: "G".into(),
                version_folder: "1.0".into(),
                started_at: 1,
                secs: 2,
                state: crate::play::tracker::SessionState::Running,
                note: None,
            },
            game_id: Some(5),
            version_id: None,
        };
        let v = serde_json::to_value(&view).unwrap();
        assert_eq!(v["state"], "running");
        assert_eq!(v["gameId"], 5);
        assert_eq!(v["versionFolder"], "1.0");
        assert!(v["versionId"].is_null());
    }

    #[derive(Default)]
    struct RecUi {
        proposals: Mutex<Vec<(String, i64)>>,
    }

    impl PlayUi for RecUi {
        fn sessions(&self, _views: Vec<PlaySessionView>) {}
        fn library_changed(&self) {}
        fn save_proposals(&self, game_folder: &str, game_id: i64) {
            self.proposals
                .lock()
                .unwrap()
                .push((game_folder.to_string(), game_id));
        }
    }

    fn view_of(fx: &Fx) -> SessionView {
        SessionView {
            id: "20261201-101500-00b0".into(),
            library: fx.lib.path().to_path_buf(),
            game_folder: "G".into(),
            version_folder: "1.0".into(),
            started_at: 1,
            secs: 2,
            state: crate::play::tracker::SessionState::Running,
            note: None,
        }
    }

    #[test]
    fn effective_engine_falls_back_to_disk_when_db_unknown() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("js")).unwrap();
        fs::write(d.path().join("js").join("rmmz_core.js"), "x").unwrap();
        assert_eq!(
            effective_engine(Engine::Unknown, d.path()),
            Engine::RpgMakerMz
        );
        // A known engine in the database always wins.
        assert_eq!(effective_engine(Engine::Godot, d.path()), Engine::Godot);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            effective_engine(Engine::Unknown, empty.path()),
            Engine::Unknown
        );
    }

    #[test]
    fn save_info_uses_detected_engine_when_db_says_unknown() {
        let fx = Fx::new();
        let k = fx.known();
        // The database knows 'unknown' (Fx scanned without engine files); NW.js is on disk now.
        let v = fx.version_root();
        fs::write(
            v.join("package.json"),
            r#"{"name":"hexgame","main":"i.html"}"#,
        )
        .unwrap();
        fs::write(v.join("nw.dll"), "x").unwrap();
        let want = k.local_appdata.join("hexgame").join("User Data");
        fs::create_dir_all(&want).unwrap();
        let info = do_save_info(&fx.state, fx.version_id, &k).unwrap();
        assert!(
            info.found.iter().any(|c| c.path == want && c.exists),
            "{:?}",
            info.found
        );
    }

    #[test]
    fn after_session_proposal_event_carries_game_id() {
        let fx = Fx::new();
        let k = fx.known();
        let dir = k.appdata.join("G");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("slot1.sav"), "x").unwrap();
        let ui = RecUi::default();
        let mut rec = fx.record("20261201-101500-00b1");
        rec.started_at = 1;
        after_session(&fx.state, &ui, &rec, &k, &ScanBudget::default());
        assert_eq!(
            *ui.proposals.lock().unwrap(),
            vec![("G".to_string(), fx.game_id)]
        );
        assert_eq!(load_proposals(fx.lib.path()).unwrap().len(), 1);
    }

    #[test]
    fn tracker_round_never_waits_on_library_lock() {
        let fx = Fx::new();
        let rec = fx.record("20261201-101500-00b2");
        let Fx { state, .. } = fx;
        let state = Arc::new(state);
        let sink = Arc::new(StateSink {
            state: state.clone(),
            ui: Arc::new(RecUi::default()),
        });
        let probe = FakeProbe::default();
        *probe.job.lock().unwrap() = Some(1);
        state.play.tracker.add(rec, Box::new(probe), 0).unwrap();
        // The import holds the library: a round must continue, recovery waits.
        let guard = state.library.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (s2, k2) = (state.clone(), sink.clone());
        let h = std::thread::spawn(move || {
            round(&s2, &k2);
            tx.send(()).unwrap();
        });
        let finished = rx.recv_timeout(Duration::from_secs(3)).is_ok();
        let deferred = state.play.recovered_for.lock().unwrap().is_none();
        drop(guard);
        h.join().unwrap();
        assert!(finished, "round() wachtte op de bibliotheek-lock");
        assert!(deferred, "herstel hoort te wachten tot de lock vrij is");
        // Lock free: the next round recovers after all.
        round(&state, &sink);
        assert!(state.play.recovered_for.lock().unwrap().is_some());
    }

    #[test]
    fn enrich_keeps_ids_when_library_busy() {
        let fx = Fx::new();
        let views = vec![view_of(&fx)];
        let first = enrich(&fx.state, views.clone(), false);
        assert_eq!(first[0].game_id, Some(fx.game_id));
        assert_eq!(first[0].version_id, Some(fx.version_id));
        let guard = fx.state.library.lock().unwrap();
        let busy = enrich(&fx.state, views.clone(), false);
        drop(guard);
        assert_eq!(busy[0].game_id, Some(fx.game_id));
        assert_eq!(busy[0].version_id, Some(fx.version_id));
        // Lock obtainable: always ids, also without cache.
        let fresh = Fx::new();
        let ids = enrich(&fresh.state, vec![view_of(&fresh)], true);
        assert!(ids[0].game_id.is_some());
    }

    fn proposal(folder: &str) -> SaveProposals {
        SaveProposals {
            game_folder: folder.into(),
            session_started: 1,
            found_at: 2,
            dirs: vec![ChangedDir {
                path: PathBuf::from("x"),
                created: true,
                modified: 3,
                location: SaveLocation::InGame,
                score: 1,
                rel: String::new(),
            }],
            truncated: false,
        }
    }

    #[test]
    fn concurrent_proposal_updates_do_not_lose_entries() {
        let fx = Fx::new();
        let state = Arc::new(fx.state);
        let lib = fx.lib.path().to_path_buf();
        let handles: Vec<_> = (0..12)
            .map(|i| {
                let (s, l) = (state.clone(), lib.clone());
                std::thread::spawn(move || {
                    s.play
                        .store_proposal(&l, proposal(&format!("Game{i}")))
                        .unwrap();
                    if i % 4 == 0 {
                        s.play.dismiss_proposal(&l, &format!("Game{i}")).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(load_proposals(&lib).unwrap().len(), 12 - 3);
    }

    #[test]
    fn mark_played_ignores_other_library() {
        let fx = Fx::new();
        let other = tempfile::tempdir().unwrap();
        mark_played_in(&fx.state, other.path(), fx.version_id);
        let last = |fx: &Fx| {
            fx.state
                .library
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .games()
                .unwrap()[0]
                .last_played
        };
        assert_eq!(last(&fx), None);
        mark_played_in(&fx.state, fx.lib.path(), fx.version_id);
        assert!(last(&fx).is_some());
    }

    fn make_read_only(fx: &Fx) {
        let mut guard = fx.state.library.lock().unwrap();
        *guard = None;
        fs::write(fx.lib.path().join(".launcher").join("lock"), "ANDERE-PC").unwrap();
        let l = open_library(fx.lib.path()).unwrap();
        assert!(l.read_only());
        *guard = Some(l);
    }

    #[test]
    fn attachments_folder_read_only_opens_existing_only() {
        let fx = Fx::new();
        let gd = fx.lib.path().join("common").join("G");
        make_read_only(&fx);
        // Does not exist yet: do not create.
        assert!(do_attachments_folder(&fx.state, Some(fx.game_id)).is_err());
        assert!(!gd.join("_attachments").exists());
        assert!(do_attachments_folder(&fx.state, None).is_err());
        // Already exists: opening is allowed.
        fs::create_dir_all(gd.join("_attachments")).unwrap();
        fs::create_dir_all(fx.lib.path().join("_attachments")).unwrap();
        assert_eq!(
            do_attachments_folder(&fx.state, Some(fx.game_id)).unwrap(),
            gd.join("_attachments")
        );
        assert!(do_attachments_folder(&fx.state, None).is_ok());
    }

    #[test]
    fn attachments_folder_creates_when_writable() {
        let fx = Fx::new();
        let p = do_attachments_folder(&fx.state, Some(fx.game_id)).unwrap();
        assert!(p.is_dir());
    }

    #[test]
    fn attachments_folder_refuses_junction_higher_up() {
        let fx = Fx::new();
        let common = fx.lib.path().join("common");
        let real = fx.lib.path().join("common_echt");
        fs::rename(&common, &real).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&common)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok, "mklink /J moet werken");
        let r = do_attachments_folder(&fx.state, Some(fx.game_id));
        assert!(r.is_err(), "{r:?}");
        assert!(!real.join("G").join("_attachments").exists());
    }

    #[test]
    fn attachments_roundtrip_through_commands() {
        let fx = Fx::new();
        let src = tempfile::tempdir().unwrap();
        fs::write(src.path().join("Walkthrough.txt"), "x").unwrap();
        let r = do_add_attachments(
            &fx.state,
            vec![src.path().join("Walkthrough.txt").to_string_lossy().into()],
            Some(fx.game_id),
        )
        .unwrap();
        assert_eq!(r.added.len(), 1, "{r:?}");
        let list = do_list_attachments(&fx.state, fx.game_id).unwrap();
        assert_eq!(list.files.len(), 1);
        let p = list.files[0].path.to_string_lossy().into_owned();
        assert!(do_resolve_open(&fx.state, &p).is_ok());
        assert!(
            do_resolve_open(
                &fx.state,
                &src.path().join("Walkthrough.txt").to_string_lossy()
            )
            .is_err()
        );
    }
}
