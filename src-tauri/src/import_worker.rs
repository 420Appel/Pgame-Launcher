//! Background threads of the import: the worker (one extraction at a time) and the inbox watcher.
//! The core (`process_next`, `watch_tick`, `clean_tick`) does not know Tauri and is testable via
//! `Ui`.

use crate::commands::{AppState, SharedState, lock, now_ts};
use crate::fsops::{extended, free_space};
use crate::i18n::tr;
use crate::import::archive_clean;
use crate::import::pipeline::{Env, PrepareOutcome, prepare};
use crate::import::place::{needs_archive_retry, place_job, retry_archive_move};
use crate::import::queue::{AttentionReason, ImportJob, JobState};
use crate::import::staging::remove_staging;
use crate::import::watch::{InboxWatcher, POLL_SECS, RealProbe};
use crate::import_commands::{
    JobView, attention_short, lib_info, pause_reason, persist_queue, queue_views, unique_job_id,
    with_queue,
};
use crate::library::Layout;
use crate::sevenzip::{Extractor, SevenZipCli};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::AppHandle;

const IDLE_WAIT: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const CLEAN_EVERY: Duration = Duration::from_secs(24 * 3600);
const PANIC_BACKOFF: Duration = Duration::from_secs(5);

/// What the worker reports outward; in production events and notifications, in tests a recorder.
pub trait Ui: Send + Sync {
    fn queue_changed(&self, views: Vec<JobView>);
    fn progress(&self, job_id: &str, state: JobState, percent: Option<u8>);
    fn library_changed(&self);
    fn notify(&self, title: &str, body: &str);
}

pub struct AppUi {
    pub app: AppHandle,
    pub state: SharedState,
}

impl Ui for AppUi {
    fn queue_changed(&self, _views: Vec<JobView>) {
        crate::import_commands::emit_queue(&self.app, &self.state);
    }
    fn progress(&self, job_id: &str, state: JobState, percent: Option<u8>) {
        crate::import_commands::emit_progress(&self.app, job_id, state, percent);
    }
    fn library_changed(&self) {
        crate::import_commands::emit_library_changed(&self.app);
    }
    fn notify(&self, title: &str, body: &str) {
        crate::background::notify(&self.app, title, body);
    }
}

fn emit_queue(state: &AppState, ui: &dyn Ui) {
    ui.queue_changed(queue_views(state));
}

fn archive_name(job: &ImportJob) -> String {
    job.archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| job.archive.to_string_lossy().into_owned())
}

/// Saves one job in the queue (by id) and persists via `persist`.
fn store_job(state: &AppState, job: &ImportJob, persist: bool) {
    let r = with_queue(state, |info, q| {
        if let Some(slot) = q.get_mut(&job.id) {
            *slot = job.clone();
            // A finished job no longer holds on to choices.
            if slot.state == JobState::Done {
                slot.decision = None;
                slot.analysis_choice = None;
            }
            if persist {
                persist_queue(info, q);
            }
        }
    });
    if let Err(e) = r {
        eprintln!("import: job opslaan mislukt: {e}");
    }
}

/// Puts `Placing` on disk (synced) before anything is moved: after a crash `recover_transient` must
/// then never delete an existing staging.
fn save_placing(state: &AppState, job: &ImportJob) -> Result<(), String> {
    with_queue(state, |info, q| {
        let slot = q
            .get_mut(&job.id)
            .ok_or_else(|| tr("worker.job_vanished", &[]))?;
        *slot = job.clone();
        if info.writable() {
            q.save(&info.root).map_err(|e| e.to_string())?;
        }
        Ok::<(), String>(())
    })?
}

fn done_message(job: &ImportJob) -> String {
    match job.result.as_ref().map(|r| r.placed.as_slice()) {
        Some([one]) => tr(
            "worker.done_one",
            &[("title", &one.title), ("folder", &one.version_folder)],
        ),
        Some(many) if !many.is_empty() => tr(
            "worker.done_many",
            &[(
                "names",
                &many
                    .iter()
                    .map(|p| p.title.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            )],
        ),
        _ => tr("worker.done_many", &[("names", &archive_name(job))]),
    }
}

/// Always cleans up at the end of a job, also on a panic: `current_job` and `cancel` (under the
/// queue lock, so a late "Stop" touches nothing anymore) and then `busy`. On a panic during
/// checking/extracting the job gets `Attention(Failed, "interne fout")` with a cleaned-up staging
/// (never reuse: the extraction may be halfway). On a panic during placing, `Placing` stays on disk
/// and `recover_placing` is enforced (the journal-driven rollback); the job is therefore not set to
/// attention.
struct BusyGuard<'a> {
    state: &'a AppState,
    job_id: String,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        let imp = &self.state.import;
        let panicking = std::thread::panicking();
        // The library first (briefly), only then the queue: the fixed lock order.
        let info = panicking.then(|| lib_info(self.state)).flatten();
        let mut clean_staging: Option<PathBuf> = None;
        {
            let mut q = crate::import_commands::lock_queue(self.state);
            if panicking {
                match q.get_mut(&self.job_id).map(|j| j.state) {
                    None | Some(JobState::Done | JobState::Skipped) => {}
                    Some(JobState::Placing) => {
                        // `Placing` is already on disk; the next `with_queue` reloads and lets
                        // `recover_placing` loose on the journal.
                        *imp.loaded_for.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    }
                    Some(_) => {
                        if let Some(j) = q.get_mut(&self.job_id) {
                            set_attention(
                                j,
                                AttentionReason::Failed {
                                    detail: tr("worker.internal_error", &[]),
                                },
                            );
                            // An interrupted extraction is never complete.
                            j.staging_kept = false;
                        }
                        if let Some(info) = &info {
                            persist_queue(info, &q);
                            clean_staging = Some(info.root.clone());
                        }
                    }
                }
            }
            *imp.current_job.lock().unwrap_or_else(|p| p.into_inner()) = None;
            if !imp.quitting.load(Ordering::SeqCst) {
                imp.cancel.store(false, Ordering::SeqCst);
            }
        }
        if let Some(root) = clean_staging
            && let Err(e) = remove_staging(&root, &self.job_id)
        {
            eprintln!("import: staging na paniek niet opgeruimd: {e}");
        }
        imp.busy.store(false, Ordering::SeqCst);
    }
}

/// Folders of games that are new through this import (only those go into the metadata queue: an
/// extra version of an existing game must not restore a previously removed link).
fn new_game_folders(r: &crate::import::queue::ImportResult) -> Vec<&str> {
    r.placed
        .iter()
        .filter(|p| p.new_game)
        .map(|p| p.game_folder.as_str())
        .collect()
}

/// Processes the oldest waiting job. Returns `false` if there was nothing to do.
pub fn process_next(state: &AppState, ex: &dyn Extractor, ui: &dyn Ui) -> bool {
    let imp = &state.import;
    if imp.quitting.load(Ordering::SeqCst) || state.organizer_busy.load(Ordering::SeqCst) {
        return false;
    }
    // First claim the job (only a copy; the queue does not change). `current_job` is set under the
    // queue lock and an old cancellation flag cleared.
    let claimed = with_queue(state, |info, q| {
        if !info.writable() || !info.enabled || imp.quitting.load(Ordering::SeqCst) {
            return None;
        }
        let i = q.next_waiting()?;
        let job = q.jobs[i].clone();
        *imp.current_job.lock().unwrap_or_else(|p| p.into_inner()) = Some(job.id.clone());
        imp.cancel.store(false, Ordering::SeqCst);
        Some((info.root.clone(), job))
    });
    let Ok(Some((lib, job))) = claimed else {
        return false;
    };
    let _guard = BusyGuard {
        state,
        job_id: job.id.clone(),
    };
    // Only now set `busy`, then read the organizer flag (the organizer does it the other way
    // around).
    imp.busy.store(true, Ordering::SeqCst);
    if state.organizer_busy.load(Ordering::SeqCst) || imp.quitting.load(Ordering::SeqCst) {
        return false;
    }
    run_job(state, ex, ui, &lib, job);
    emit_queue(state, ui);
    true
}

/// Outcome of a protected round of the worker.
#[derive(Debug, PartialEq, Eq)]
pub enum Round {
    Worked,
    Idle,
    Panicked,
}

/// Like `process_next`, but a panic is caught (the `BusyGuard` has then already set the job to
/// attention and released `busy`).
pub fn process_guarded(state: &AppState, ex: &dyn Extractor, ui: &dyn Ui) -> Round {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process_next(state, ex, ui))) {
        Ok(true) => Round::Worked,
        Ok(false) => Round::Idle,
        Err(_) => {
            eprintln!("import: de worker is gecrasht; de job staat op aandacht of wordt hersteld");
            // After a panic during placing this reloads the queue and recovers `Placing`.
            let _ = with_queue(state, |_, _| ());
            emit_queue(state, ui);
            Round::Panicked
        }
    }
}

fn run_job(state: &AppState, ex: &dyn Extractor, ui: &dyn Ui, lib: &PathBuf, mut job: ImportJob) {
    let imp = &state.import;
    let id = job.id.clone();

    // Only repeat the archive step: the game is already in the library. `Placing` stays here in
    // memory (not on disk): after a crash `Waiting` + result is the right state.
    if needs_archive_retry(&job) {
        job.state = JobState::Placing;
        job.progress = None;
        store_job(state, &job, false);
        emit_queue(state, ui);
        let in_lib = {
            let Ok(guard) = lock(state) else { return };
            match guard.as_ref() {
                Some(l) if l.root() == lib.as_path() => {
                    retry_archive_move(lib, &mut job, now_ts());
                    true
                }
                _ => false,
            }
        };
        if !in_lib {
            job.state = JobState::Waiting;
        }
        store_job(state, &job, true);
        if job.state == JobState::Done {
            ui.notify(&tr("worker.title", &[]), &done_message(&job));
        } else if job.state == JobState::Attention {
            attention_notice(ui, &job);
        }
        return;
    }

    let password = imp
        .passwords
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&id);
    let free = |p: &std::path::Path| free_space(p);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let loaded = crate::settings::load(&state.settings_dir);
    let move_dropped = loaded.move_dropped_archives;
    let user_passwords = loaded.archive_passwords;
    let env = Env {
        lib,
        extractor: ex,
        free_space: &free,
        cancel: &imp.cancel,
        today: &today,
        now: now_ts(),
        user_passwords: &user_passwords,
        move_dropped,
        same_volume: &crate::fsops::same_volume,
    };

    // Progress: every state change is saved, percentages at most 4x per second.
    let mut last_state: Option<JobState> = None;
    let mut last_emit: Option<Instant> = None;
    let mut report = |st: JobState, pct: Option<u8>| {
        let changed = last_state != Some(st);
        let _ = with_queue(state, |info, q| {
            if let Some(j) = q.get_mut(&id) {
                j.state = st;
                j.progress = pct;
                if changed {
                    persist_queue(info, q);
                }
            }
        });
        if changed {
            last_state = Some(st);
            last_emit = Some(Instant::now());
            ui.progress(&id, st, pct);
            emit_queue(state, ui);
        } else if last_emit.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
            last_emit = Some(Instant::now());
            ui.progress(&id, st, pct);
        }
    };
    let outcome = prepare(&mut job, &env, password.as_deref(), &mut report);

    match outcome {
        PrepareOutcome::Attention(reason) => {
            set_attention(&mut job, reason);
            store_job(state, &job, true);
            attention_notice(ui, &job);
        }
        PrepareOutcome::Cancelled => {
            let _ = remove_staging(lib, &id);
            job.progress = None;
            job.staging_kept = false;
            job.updated_at = now_ts();
            job.state = if imp.quitting.load(Ordering::SeqCst) {
                JobState::Waiting
            } else {
                JobState::Skipped
            };
            store_job(state, &job, true);
        }
        PrepareOutcome::Ready(prepared) => {
            job.state = JobState::Placing;
            job.progress = None;
            job.updated_at = now_ts();
            if let Err(e) = save_placing(state, &job) {
                // Without `Placing` on disk nothing may be moved.
                set_attention(
                    &mut job,
                    AttentionReason::Failed {
                        detail: tr("worker.queue_save_failed", &[("error", &e)]),
                    },
                );
                job.staging_kept = true;
                store_job(state, &job, false);
                attention_notice(ui, &job);
                return;
            }
            emit_queue(state, ui);
            ui.progress(&id, JobState::Placing, None);

            let mut new_game_ids: Vec<i64> = Vec::new();
            let placed_in_lib = {
                let mut guard = match lock(state) {
                    Ok(g) => g,
                    Err(_) => return,
                };
                match guard.as_mut() {
                    Some(l) if l.root() == lib.as_path() => {
                        let place_env = Env {
                            now: now_ts(),
                            ..env
                        };
                        place_job(&mut job, &prepared, &place_env);
                        if job.result.as_ref().is_some_and(|r| !r.placed.is_empty())
                            && let Err(e) = l.rescan()
                        {
                            eprintln!("import: bibliotheek bijwerken mislukt: {e}");
                        }
                        if let Some(r) = job.result.as_ref() {
                            new_game_ids = new_game_folders(r)
                                .into_iter()
                                .filter_map(|f| l.game_id_by_folder(f).ok().flatten())
                                .collect();
                        }
                        true
                    }
                    _ => false,
                }
            };
            if !placed_in_lib {
                // The library disappeared during extraction: nothing placed, try again.
                let _ = remove_staging(lib, &id);
                job.state = JobState::Waiting;
                job.staging_kept = false;
                store_job(state, &job, true);
                return;
            }
            store_job(state, &job, true);
            // Metadata search starts after placing, without the library lock.
            crate::scrape_commands::enqueue_after_import(state, &new_game_ids);
            if job.result.as_ref().is_some_and(|r| !r.placed.is_empty()) {
                ui.library_changed();
            }
            match job.state {
                JobState::Done => ui.notify(&tr("worker.title", &[]), &done_message(&job)),
                JobState::Attention => attention_notice(ui, &job),
                _ => {}
            }
        }
    }
}

fn set_attention(job: &mut ImportJob, reason: AttentionReason) {
    job.state = JobState::Attention;
    job.progress = None;
    job.attention = Some(reason);
    job.updated_at = now_ts();
}

fn attention_notice(ui: &dyn Ui, job: &ImportJob) {
    let short = job
        .attention
        .as_ref()
        .map_or_else(|| tr("att_short.failed", &[]), attention_short);
    ui.notify(
        &tr("worker.attention_title", &[]),
        &tr(
            "worker.attention_body",
            &[("name", &archive_name(job)), ("reason", &short)],
        ),
    );
}

/// Determines and saves the pause reason; returns `Some(new reason)` if it changed.
pub fn refresh_pause(state: &AppState) -> (Option<String>, bool) {
    let info = lib_info(state);
    // Loads/recovers the queue (sets `queue_error`).
    let _ = with_queue(state, |_, _| ());
    let seven_zip_error = state
        .import
        .seven_zip
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .err()
        .cloned();
    let queue_error = state
        .import
        .queue_error
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let reason = pause_reason(
        info.is_some(),
        info.as_ref().map_or(Layout::Legacy, |i| i.layout),
        info.as_ref().is_some_and(|i| i.read_only),
        info.as_ref().is_some_and(|i| i.enabled),
        seven_zip_error.as_deref(),
        state.organizer_busy.load(Ordering::SeqCst),
        queue_error.as_deref(),
    );
    let mut slot = state
        .import
        .paused_reason
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let changed = *slot != reason;
    slot.clone_from(&reason);
    (reason, changed)
}

fn worker_loop(state: SharedState, ui: Arc<dyn Ui>) {
    loop {
        if state.import.quitting.load(Ordering::SeqCst) {
            return;
        }
        let (reason, changed) = refresh_pause(&state);
        if changed {
            emit_queue(&state, ui.as_ref());
        }
        if reason.is_some() {
            state.import.wait_wake(IDLE_WAIT);
            continue;
        }
        let exe = state
            .import
            .seven_zip
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .ok()
            .map(|i| i.exe.clone());
        let Some(exe) = exe else {
            state.import.wait_wake(IDLE_WAIT);
            continue;
        };
        let ex = SevenZipCli { exe };
        match process_guarded(&state, &ex, ui.as_ref()) {
            Round::Worked => {}
            Round::Idle => {
                state.import.wait_wake(IDLE_WAIT);
            }
            Round::Panicked => {
                state.import.wait_wake(PANIC_BACKOFF);
            }
        }
    }
}

/// One round of the watcher: new sets from the inbox into the queue. `true` on a change.
pub fn watch_tick(state: &AppState, watcher: &mut InboxWatcher, now: i64) -> bool {
    let Some(info) = lib_info(state) else {
        return false;
    };
    if !info.writable() || state.organizer_busy.load(Ordering::SeqCst) {
        return false;
    }
    let inbox = info.inbox();
    if info.enabled {
        if let Err(e) = std::fs::create_dir_all(extended(&inbox)) {
            eprintln!("import: inbox aanmaken mislukt: {e}");
            return false;
        }
    } else if !extended(&inbox).is_dir() {
        // Disabled: the library is not touched (also no inbox created).
        state
            .import
            .held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        return false;
    }
    let Ok(snapshot) = with_queue(state, |_, q| q.clone()) else {
        return false;
    };
    let ready = watcher.poll(&inbox, now, &RealProbe, &snapshot);
    *state.import.held.lock().unwrap_or_else(|p| p.into_inner()) = watcher.held().to_vec();
    // Disabled: do show what is waiting, but put nothing in the queue.
    if !info.enabled || ready.is_empty() {
        return false;
    }
    let ready = match crate::import_commands::seven_zip_exe(state) {
        Some(exe) => skip_tool_packages(&SevenZipCli { exe }, ready),
        None => ready,
    };
    if ready.is_empty() {
        return false;
    }
    with_queue(state, |info, q| {
        let before = q.jobs.clone();
        for parts in ready {
            let id = unique_job_id(q);
            q.enqueue(parts, false, id, now);
        }
        let changed = q.jobs != before;
        if changed {
            persist_queue(info, q);
        }
        changed
    })
    .unwrap_or(false)
}

/// Leaves an official MTool or Locale Emulator zip in the inbox: it is not a game. The file is
/// never deleted or moved; once per path it is reported that the tool can be installed via
/// Settings.
fn skip_tool_packages(
    ex: &dyn Extractor,
    ready: Vec<Vec<crate::import::queue::PartStamp>>,
) -> Vec<Vec<crate::import::queue::PartStamp>> {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    // Only tool outcomes, per (path, size, mtime): a changed file is looked at again; a different
    // zip is simply queued and so never blocked.
    static SEEN: OnceLock<Mutex<HashSet<(PathBuf, u64, i64)>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    ready
        .into_iter()
        .filter(|parts| {
            let [one] = parts.as_slice() else {
                return true;
            };
            if !one
                .path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                return true;
            }
            let key = (one.path.clone(), one.size, one.mtime);
            if seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&key)
            {
                return false;
            }
            let tool = ex.list(&one.path, None).ok().and_then(|l| {
                let p: Vec<String> = l.entries.into_iter().map(|e| e.path).collect();
                if crate::mtool::is_mtool_package(&p) {
                    Some("MTool")
                } else if crate::locale_emu::is_le_package(&p) {
                    Some("Locale Emulator")
                } else {
                    None
                }
            });
            if let Some(name) = tool {
                seen.lock().unwrap_or_else(|p| p.into_inner()).insert(key);
                eprintln!("import: {name}-pakket in de inbox: installeer via Instellingen");
            }
            tool.is_none()
        })
        .collect()
}

/// Cleans up expired archives (under the library lock). `None` if it did not run (no organized,
/// writable library), otherwise `Some(something was deleted)`.
pub fn clean_tick(state: &AppState, days: u32) -> Option<bool> {
    let guard = lock(state).ok()?;
    let l = guard.as_ref()?;
    if l.read_only() || l.layout() != Layout::Organized {
        return None;
    }
    match archive_clean::auto_clean(l.root(), chrono::Local::now().date_naive(), days, now_ts()) {
        Ok(r) => {
            for (id, e) in &r.errors {
                eprintln!("import: archief opruimen {id}: {e}");
            }
            Some(!r.deleted.is_empty())
        }
        Err(e) => {
            eprintln!("import: archief opruimen mislukt: {e}");
            Some(false)
        }
    }
}

/// One round of the watcher (look at the inbox, clean up if needed).
fn watch_round(
    state: &AppState,
    ui: &dyn Ui,
    watcher: &mut InboxWatcher,
    last_clean: &mut Option<Instant>,
) {
    if watch_tick(state, watcher, now_ts()) {
        state.import.wake();
        emit_queue(state, ui);
    }
    if last_clean.is_none_or(|t| t.elapsed() >= CLEAN_EVERY)
        && lib_info(state).is_some_and(|i| i.enabled)
    {
        let s = crate::settings::load(&state.settings_dir);
        if s.auto_delete_archives
            && let Some(deleted) = clean_tick(state, s.archive_days)
        {
            *last_clean = Some(Instant::now());
            if deleted {
                ui.library_changed();
            }
        }
    }
}

fn watcher_loop(state: SharedState, ui: Arc<dyn Ui>) {
    let mut watcher = InboxWatcher::default();
    let mut last_clean: Option<Instant> = None;
    loop {
        if state.import.quitting.load(Ordering::SeqCst) {
            return;
        }
        let round = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            watch_round(&state, ui.as_ref(), &mut watcher, &mut last_clean)
        }));
        if round.is_err() {
            eprintln!("import: de inbox-bewaker is gecrasht; hij probeert het zo opnieuw");
            watcher = InboxWatcher::default();
            std::thread::sleep(PANIC_BACKOFF);
        }
        for _ in 0..POLL_SECS {
            if state.import.quitting.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// Recovers the queue and starts worker and watcher.
pub fn start(app: AppHandle, state: SharedState) {
    // First load and recover (Queue::load, recover_transient, recover_placing), then the threads.
    if let Err(e) = with_queue(&state, |_, _| ()) {
        eprintln!("import: {e}");
    }
    let ui: Arc<dyn Ui> = Arc::new(AppUi {
        app,
        state: state.clone(),
    });
    let (s1, u1) = (state.clone(), ui.clone());
    std::thread::Builder::new()
        .name("import-worker".into())
        .spawn(move || worker_loop(s1, u1))
        .expect("worker-thread starten");
    std::thread::Builder::new()
        .name("import-watcher".into())
        .spawn(move || watcher_loop(state, ui))
        .expect("bewaker-thread starten");
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_new_games_go_to_metadata() {
        use crate::import::queue::{ImportResult, PlacedGame};
        let p = |f: &str, new| PlacedGame {
            game_folder: f.into(),
            new_game: new,
            ..Default::default()
        };
        let r = ImportResult {
            placed: vec![p("A", true), p("B", false)],
            ..Default::default()
        };
        assert_eq!(super::new_game_folders(&r), vec!["A"]);
    }

    use super::*;
    use crate::import::pipeline::testkit::lab;

    #[test]
    fn le_zip_in_inbox_is_not_queued() {
        use crate::sevenzip::{FakeArchive, FakeExtractor};
        let arc = |files: &[&str]| FakeArchive {
            files: files
                .iter()
                .map(|f| (f.to_string(), b"x".to_vec()))
                .collect(),
            header_encrypted: false,
            ..Default::default()
        };
        let mut ex = FakeExtractor::default();
        ex.archives.insert(
            "le-inbox.zip".into(),
            arc(&["LEProc.exe", "LoaderDll.dll", "LocaleEmulator.dll"]),
        );
        ex.archives.insert(
            "gamele.zip".into(),
            arc(&["Game/LEProc.exe", "Game/Game.exe"]),
        );
        let stamp = |n: &str| {
            vec![crate::import::queue::PartStamp {
                path: PathBuf::from(r"D:\inbox").join(n),
                size: 1,
                mtime: 0,
            }]
        };
        let out = skip_tool_packages(&ex, vec![stamp("LE-inbox.zip"), stamp("GameLE.zip")]);
        assert_eq!(out.len(), 1);
        assert!(out[0][0].path.ends_with("GameLE.zip"));
    }

    #[test]
    fn mtool_zip_in_inbox_is_not_queued() {
        use crate::sevenzip::{FakeArchive, FakeExtractor};
        let arc = |files: &[&str]| FakeArchive {
            files: files
                .iter()
                .map(|f| (f.to_string(), b"x".to_vec()))
                .collect(),
            header_encrypted: false,
            ..Default::default()
        };
        let mut ex = FakeExtractor::default();
        ex.archives.insert(
            "mtool.zip".into(),
            arc(&[
                "MTool/Tool/MTool.exe",
                "MTool/Tool/loaders/MToolLauncher.exe",
            ]),
        );
        ex.archives
            .insert("game.zip".into(), arc(&["Game/MTool.exe", "Game/Game.exe"]));
        let stamp = |n: &str| {
            vec![crate::import::queue::PartStamp {
                path: PathBuf::from(r"D:\inbox").join(n),
                size: 1,
                mtime: 0,
            }]
        };
        let out = skip_tool_packages(&ex, vec![stamp("MTool.zip"), stamp("Game.zip")]);
        assert_eq!(out.len(), 1);
        assert!(out[0][0].path.ends_with("Game.zip"));
        // Second round: the MTool zip is not read again.
        let again = skip_tool_packages(&ex, vec![stamp("MTool.zip")]);
        assert!(again.is_empty());
        let lists = ex
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| *c == "list mtool.zip")
            .count();
        assert_eq!(lists, 1);
        // A changed file (different mtime) is looked at again.
        let mut changed = stamp("MTool.zip");
        changed[0].mtime = 5;
        assert!(skip_tool_packages(&ex, vec![changed]).is_empty());
        assert_eq!(ex.calls.lock().unwrap().len(), 3);
    }
    use crate::import::queue::PartStamp;
    use crate::library::Library;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Rec {
        notes: Mutex<Vec<String>>,
        library_changes: Mutex<u32>,
        progress: Mutex<Vec<JobState>>,
    }
    impl Ui for Rec {
        fn queue_changed(&self, _: Vec<JobView>) {}
        fn progress(&self, _: &str, st: JobState, _: Option<u8>) {
            self.progress.lock().unwrap().push(st);
        }
        fn library_changed(&self) {
            *self.library_changes.lock().unwrap() += 1;
        }
        fn notify(&self, _: &str, body: &str) {
            self.notes.lock().unwrap().push(body.to_string());
        }
    }

    fn state_for(lab: &crate::import::pipeline::testkit::Lab) -> (AppState, tempfile::TempDir) {
        let cfg = tempfile::tempdir().unwrap();
        let st = AppState::new(
            cfg.path().to_path_buf(),
            Some(Library::open(&lab.lib, "HOST").unwrap()),
            None,
        );
        crate::import::set_import_enabled(&lab.lib, true).unwrap();
        (st, cfg)
    }

    fn enqueue(state: &AppState, job: &ImportJob) {
        with_queue(state, |info, q| {
            q.enqueue(
                job.parts.clone(),
                job.external,
                job.id.clone(),
                job.added_at,
            );
            persist_queue(info, q);
        })
        .unwrap();
    }

    #[test]
    fn import_enqueues_metadata_only_when_auto_metadata_is_on() {
        for (auto, expected) in [(true, 1usize), (false, 0)] {
            let lab = lab();
            let (state, _cfg) = state_for(&lab);
            crate::commands::update_settings(&state, |s| s.auto_metadata = auto).unwrap();
            // A new game (the library does not know Satani yet).
            lab.put_archive("satani_kasumi_cant_live_without_you-v1.12.zip");
            enqueue(
                &state,
                &lab.job("satani_kasumi_cant_live_without_you-v1.12.zip"),
            );
            assert!(process_next(&state, &lab.ex, &Rec::default()));
            let queued = state.meta.queued();
            assert_eq!(queued.len(), expected, "auto={auto}");
            if auto {
                let g = lock(&state).unwrap();
                let games = g.as_ref().unwrap().games().unwrap();
                let satani = games
                    .iter()
                    .find(|x| x.title.to_lowercase().contains("satani"))
                    .expect("nieuwe game");
                assert_eq!(satani.id, queued[0]);
            }
        }
    }

    #[test]
    fn new_version_of_existing_game_does_not_go_to_metadata() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        crate::commands::update_settings(&state, |s| s.auto_metadata = true).unwrap();
        // Gladiator is already in the library: this becomes an extra version, not a new game.
        enqueue(&state, &lab.job("Gladiator Who Fucks v0.9.rar"));
        assert!(process_next(&state, &lab.ex, &Rec::default()));
        assert!(state.meta.queued().is_empty());
    }

    #[test]
    fn worker_imports_next_waiting_job() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        let ui = Rec::default();
        assert!(process_next(&state, &lab.ex, &ui));
        let views = queue_views(&state);
        assert_eq!(views[0].job.state, JobState::Done, "{:?}", views[0].job);
        assert!(views[0].job.decision.is_none() && views[0].job.analysis_choice.is_none());
        assert!(!state.import.busy.load(Ordering::SeqCst));
        assert!(!lab.inbox("Gladiator Who Fucks v0.9.rar").exists());
        assert_eq!(*ui.library_changes.lock().unwrap(), 1);
        assert!(ui.notes.lock().unwrap()[0].starts_with("Import klaar: "));
        assert!(ui.progress.lock().unwrap().contains(&JobState::Extracting));
        // Queue is on disk with the outcome.
        let saved = crate::import::queue::Queue::load(&lab.lib).unwrap();
        assert_eq!(saved.jobs[0].state, JobState::Done);
        // Nothing left to do.
        assert!(!process_next(&state, &lab.ex, &ui));
    }

    #[test]
    fn attention_job_notifies_and_waits_for_user() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("pdf-pages-to-jpg.zip");
        enqueue(&state, &job);
        let ui = Rec::default();
        assert!(process_next(&state, &lab.ex, &ui));
        let views = queue_views(&state);
        assert_eq!(views[0].job.state, JobState::Attention);
        let note = ui.notes.lock().unwrap()[0].clone();
        assert!(
            note.starts_with("Aandacht nodig: pdf-pages-to-jpg.zip — "),
            "{note}"
        );
        assert!(lab.inbox("pdf-pages-to-jpg.zip").exists());
        assert!(!process_next(&state, &lab.ex, &ui));
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        /// `test()` waits until cancelled (like 7-Zip during a long check).
        BlockUntilCancel,
        PanicOnList,
        /// Writes a half result in the target folder and then panics during extraction.
        PanicOnExtract,
    }

    struct TestEx<'a> {
        inner: &'a crate::sevenzip::FakeExtractor,
        mode: Mode,
        entered: std::sync::atomic::AtomicBool,
    }

    impl<'a> TestEx<'a> {
        fn new(inner: &'a crate::sevenzip::FakeExtractor, mode: Mode) -> Self {
            TestEx {
                inner,
                mode,
                entered: Default::default(),
            }
        }
    }

    impl Extractor for TestEx<'_> {
        fn list(
            &self,
            archive: &std::path::Path,
            password: Option<&str>,
        ) -> Result<crate::sevenzip::Listing, crate::sevenzip::ArchiveError> {
            if self.mode == Mode::PanicOnList {
                panic!("opzettelijke testpanic");
            }
            self.inner.list(archive, password)
        }
        fn test(
            &self,
            archive: &std::path::Path,
            password: Option<&str>,
            cancel: &std::sync::atomic::AtomicBool,
            progress: &mut dyn FnMut(u8),
        ) -> Result<(), crate::sevenzip::ArchiveError> {
            if self.mode == Mode::BlockUntilCancel {
                self.entered.store(true, Ordering::SeqCst);
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(20) {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(crate::sevenzip::ArchiveError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            self.inner.test(archive, password, cancel, progress)
        }
        fn extract(
            &self,
            archive: &std::path::Path,
            dest: &std::path::Path,
            password: Option<&str>,
            cancel: &std::sync::atomic::AtomicBool,
            progress: &mut dyn FnMut(u8),
        ) -> Result<(), crate::sevenzip::ArchiveError> {
            if self.mode == Mode::PanicOnExtract {
                std::fs::write(dest.join("half.bin"), b"half").unwrap();
                panic!("opzettelijke testpanic tijdens uitpakken");
            }
            self.inner
                .extract(archive, dest, password, cancel, progress)
        }
        fn check_password(
            &self,
            archive: &std::path::Path,
            password: &str,
        ) -> Result<bool, crate::sevenzip::ArchiveError> {
            self.inner.check_password(archive, password)
        }
    }

    fn wait_entered(ex: &TestEx) {
        let start = Instant::now();
        while !ex.entered.load(Ordering::SeqCst) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker startte niet"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn stop_cancels_only_the_current_job() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let first = lab.job("Gladiator Who Fucks v0.9.rar");
        let second = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        enqueue(&state, &first);
        enqueue(&state, &second);
        let ui = Rec::default();
        let blocking = TestEx::new(&lab.ex, Mode::BlockUntilCancel);
        std::thread::scope(|s| {
            let h = s.spawn(|| process_next(&state, &blocking, &ui));
            wait_entered(&blocking);
            crate::import_commands::request_cancel(&state).unwrap();
            assert!(h.join().unwrap());
        });
        let views = queue_views(&state);
        let state_of = |id: &str| views.iter().find(|v| v.job.id == id).unwrap().job.state;
        assert_eq!(state_of(&first.id), JobState::Skipped);
        assert_eq!(state_of(&second.id), JobState::Waiting);
        // The archive stays in the inbox and the flags are clean.
        assert!(lab.inbox("Gladiator Who Fucks v0.9.rar").exists());
        assert!(!state.import.busy.load(Ordering::SeqCst));
        assert!(!state.import.cancel.load(Ordering::SeqCst));
        assert!(state.import.current_job.lock().unwrap().is_none());
        // A late click without a running job does nothing, so also not to the next job.
        crate::import_commands::request_cancel(&state).unwrap();
        assert!(!state.import.cancel.load(Ordering::SeqCst));
        assert!(process_next(&state, &lab.ex, &ui));
        let views = queue_views(&state);
        assert_ne!(
            views
                .iter()
                .find(|v| v.job.id == second.id)
                .unwrap()
                .job
                .state,
            JobState::Skipped
        );
    }

    #[test]
    fn quit_returns_running_job_to_waiting() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        let ui = Rec::default();
        let blocking = TestEx::new(&lab.ex, Mode::BlockUntilCancel);
        std::thread::scope(|s| {
            let h = s.spawn(|| process_next(&state, &blocking, &ui));
            wait_entered(&blocking);
            // Like `background::quit`.
            state.import.quitting.store(true, Ordering::SeqCst);
            state.import.cancel.store(true, Ordering::SeqCst);
            h.join().unwrap();
        });
        assert_eq!(queue_views(&state)[0].job.state, JobState::Waiting);
        assert!(!state.import.busy.load(Ordering::SeqCst));
        // After shutdown nothing starts anymore.
        assert!(!process_next(&state, &lab.ex, &ui));
    }

    #[test]
    fn worker_panic_marks_job_and_releases_busy() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        let ui = Rec::default();
        let bomb = TestEx::new(&lab.ex, Mode::PanicOnList);
        assert_eq!(process_guarded(&state, &bomb, &ui), Round::Panicked);
        assert!(!state.import.busy.load(Ordering::SeqCst));
        assert!(state.import.current_job.lock().unwrap().is_none());
        let v = &queue_views(&state)[0].job;
        assert_eq!(v.state, JobState::Attention);
        assert_eq!(
            v.attention,
            Some(AttentionReason::Failed {
                detail: "interne fout".into()
            })
        );
        // The queue is also on disk, and the worker lives on.
        let saved = crate::import::queue::Queue::load(&lab.lib).unwrap();
        assert_eq!(saved.jobs[0].state, JobState::Attention);
        assert_eq!(process_guarded(&state, &lab.ex, &ui), Round::Idle);
    }

    fn on_disk(lab: &crate::import::pipeline::testkit::Lab) -> crate::import::queue::Queue {
        crate::import::queue::Queue::load(&lab.lib).unwrap()
    }

    #[test]
    fn panic_during_extract_never_keeps_half_staging() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        let ui = Rec::default();
        let bomb = TestEx::new(&lab.ex, Mode::PanicOnExtract);
        assert_eq!(process_guarded(&state, &bomb, &ui), Round::Panicked);
        let v = &queue_views(&state)[0].job;
        assert_eq!(v.state, JobState::Attention);
        assert!(
            !v.staging_kept,
            "een afgebroken uitpakking is niet compleet"
        );
        assert!(!lab.lib.join("staging").join(&job.id).exists());
        assert!(!on_disk(&lab).jobs[0].staging_kept);
        // Retrying extracts fresh and succeeds.
        crate::import_commands::do_action(&state, &job.id, crate::import::queue::UserAction::Retry)
            .unwrap();
        assert_eq!(process_guarded(&state, &lab.ex, &ui), Round::Worked);
        assert_eq!(queue_views(&state)[0].job.state, JobState::Done);
    }

    #[test]
    fn panic_during_place_keeps_placing_and_recovers() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        let common_before = crate::import::pipeline::testkit::names(&lab.lib.join("common"));
        let ui = Rec::default();
        crate::import::place::PANIC_AT_COMMIT.with(|c| c.set(true));
        assert_eq!(process_guarded(&state, &lab.ex, &ui), Round::Panicked);
        // Not overwritten to "interne fout": `recover_placing` has rolled back.
        let v = &queue_views(&state)[0].job;
        assert_eq!(v.state, JobState::Waiting, "{v:?}");
        assert_eq!(v.attention, None);
        assert!(!lab.lib.join("staging").join(&job.id).exists());
        assert!(lab.inbox("Gladiator Who Fucks v0.9.rar").exists());
        assert_eq!(
            crate::import::pipeline::testkit::names(&lab.lib.join("common")),
            common_before
        );
        assert_eq!(on_disk(&lab).jobs[0].state, JobState::Waiting);
        assert!(state.import.current_job.lock().unwrap().is_none());
        assert!(!state.import.busy.load(Ordering::SeqCst));
        // The next round simply places.
        assert_eq!(process_guarded(&state, &lab.ex, &ui), Round::Worked);
        assert_eq!(queue_views(&state)[0].job.state, JobState::Done);
    }

    #[test]
    fn running_job_is_never_recovered_and_library_switch_is_refused() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        // A job in Extracting with staging, in use by the worker.
        let staging = lab.lib.join("staging").join(&job.id);
        std::fs::create_dir_all(staging.join("x")).unwrap();
        std::fs::write(staging.join("x").join("bezig.bin"), b"1").unwrap();
        with_queue(&state, |info, q| {
            q.get_mut(&job.id).unwrap().state = JobState::Extracting;
            persist_queue(info, q);
        })
        .unwrap();
        *state.import.current_job.lock().unwrap() = Some(job.id.clone());
        state.import.busy.store(true, Ordering::SeqCst);
        assert_eq!(
            crate::import_commands::ensure_import_idle(&state).unwrap_err(),
            "Wacht tot de import klaar is"
        );
        // A reload (e.g. after a writability switch) leaves the running job alone.
        *state.import.loaded_for.lock().unwrap() = None;
        with_queue(&state, |_, _| ()).unwrap();
        assert!(staging.join("x").join("bezig.bin").exists());
        assert_eq!(queue_views(&state)[0].job.state, JobState::Extracting);
        // Done: now a leftover Extracting is recovered, and switching is allowed.
        *state.import.current_job.lock().unwrap() = None;
        state.import.busy.store(false, Ordering::SeqCst);
        assert!(crate::import_commands::ensure_import_idle(&state).is_ok());
        *state.import.loaded_for.lock().unwrap() = None;
        with_queue(&state, |_, _| ()).unwrap();
        assert!(!staging.exists());
        assert_eq!(queue_views(&state)[0].job.state, JobState::Waiting);
    }

    #[test]
    fn import_is_off_by_default_and_touches_nothing_until_enabled() {
        let lab = lab();
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(
            cfg.path().to_path_buf(),
            Some(Library::open(&lab.lib, "HOST").unwrap()),
            None,
        );
        let queue_json = crate::import::import_dir(&lab.lib).join("queue.json");
        let no_staging_jobs = || {
            std::fs::read_dir(lab.lib.join("staging"))
                .map(|rd| rd.count() == 0)
                .unwrap_or(true)
        };
        // Starting the worker (loading/recovering) writes nothing.
        with_queue(&state, |_, _| ()).unwrap();
        assert!(!crate::import::import_enabled(&lab.lib));
        assert_eq!(
            refresh_pause(&state).0.as_deref(),
            Some("Importeren staat uit voor deze bibliotheek")
        );
        assert!(!build_enabled(&state));
        let mut w = InboxWatcher::default();
        assert!(!watch_tick(&state, &mut w, 1000));
        assert!(!watch_tick(&state, &mut w, 1000 + 60));
        assert!(!watch_tick(&state, &mut w, 1000 + 120));
        assert!(queue_views(&state).is_empty());
        let ui = Rec::default();
        assert!(!process_next(&state, &lab.ex, &ui));
        assert!(!queue_json.exists(), "geen queue.json zolang het uit staat");
        assert!(no_staging_jobs());
        assert!(lab.inbox("Gladiator Who Fucks v0.9.rar").exists());
        // It is visible what is ready or waiting in the inbox (`held` is updated).

        // Explicitly enable.
        crate::import_commands::do_set_enabled(&state, true).unwrap();
        assert!(crate::import::import_enabled(&lab.lib));
        assert!(build_enabled(&state));
        assert!(watch_tick(&state, &mut w, 1000 + 180));
        assert_eq!(queue_views(&state).len(), 3);
        assert!(queue_json.exists());
        // And off again: nothing more is picked up, existing jobs keep waiting.
        crate::import_commands::do_set_enabled(&state, false).unwrap();
        assert!(!crate::import::import_enabled(&lab.lib));
        assert_eq!(
            refresh_pause(&state).0.as_deref(),
            Some("Importeren staat uit voor deze bibliotheek")
        );
        assert!(!process_next(&state, &lab.ex, &ui));
        assert!(
            queue_views(&state)
                .iter()
                .all(|v| v.job.state == JobState::Waiting)
        );
    }

    fn build_enabled(state: &AppState) -> bool {
        crate::import_commands::build_status(state).enabled
    }

    #[test]
    fn archive_retry_does_not_persist_placing() {
        // The in-memory state `Placing` of an archive-only retry must not reach disk.
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let job = lab.job("Gladiator Who Fucks v0.9.rar");
        enqueue(&state, &job);
        store_job(
            &state,
            &{
                let mut j = job.clone();
                j.state = JobState::Placing;
                j
            },
            false,
        );
        let saved = crate::import::queue::Queue::load(&lab.lib).unwrap();
        assert!(saved.jobs.is_empty() || saved.jobs[0].state != JobState::Placing);
    }

    #[test]
    fn organizer_busy_blocks_worker() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        enqueue(&state, &lab.job("Gladiator Who Fucks v0.9.rar"));
        *state.import.seven_zip.lock().unwrap() = Ok(crate::sevenzip::SevenZipInfo {
            exe: "7z.exe".into(),
            version: "26.06".into(),
            source: crate::sevenzip::SevenZipSource::Bundled,
        });
        assert_eq!(refresh_pause(&state), (None, false));
        state.organizer_busy.store(true, Ordering::SeqCst);
        let ui = Rec::default();
        assert!(!process_next(&state, &lab.ex, &ui));
        assert!(!state.import.busy.load(Ordering::SeqCst));
        assert_eq!(queue_views(&state)[0].job.state, JobState::Waiting);
        let (reason, changed) = refresh_pause(&state);
        assert!(reason.unwrap().contains("organizer"));
        assert!(changed);
    }

    #[test]
    fn watcher_enqueues_only_stable_sets() {
        let lab = lab();
        let (state, _cfg) = state_for(&lab);
        let mut w = InboxWatcher::default();
        assert!(!watch_tick(&state, &mut w, 1000));
        assert!(queue_views(&state).is_empty());
        // After the stable period the three archives from the fixture are reported.
        assert!(watch_tick(&state, &mut w, 1000 + 60));
        let views = queue_views(&state);
        assert_eq!(views.len(), 3);
        assert!(views.iter().all(|v| !v.job.external));
        assert!(
            views
                .iter()
                .all(|v| v.job.parts.iter().all(|p: &PartStamp| p.size > 0))
        );
        // Polling again gives no new jobs.
        assert!(!watch_tick(&state, &mut w, 1000 + 120));
        assert_eq!(queue_views(&state).len(), 3);
    }
}
