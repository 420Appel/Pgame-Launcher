//! Tauri commands for the organizer: proposal, check, execute, resume and undo. The real work lives
//! in `do_*` functions (testable without a GUI); the commands are thin wrappers that run the
//! blocking work off the UI thread and emit progress as an event.

use crate::commands::{
    AppState, SharedState, blocking, clear_plan, lock, lock_plan, missing_library_error, now_ts,
    open_error_of, open_library,
};
use crate::fsops::is_within;
use crate::i18n::tr;
use crate::import::matching::load_existing;
use crate::journal::{self, Action, RunSummary, journal_dir, list_runs, load_run, new_run_id};
use crate::library::{Layout, Library};
use crate::model::ScanMode;
use crate::organizer::exec::{self, ExecReport, FailedAction, Progress};
use crate::organizer::merge::{MergeOverrides, MergePlan, plan_merge};
use crate::organizer::merge_exec;
use crate::organizer::plan::{PlanOverrides, PlanProblem, ReorgPlan, plan_reorganization};
use crate::organizer::rename::{self, RenameItem, RenamePlan, Select};
use crate::organizer::repair::{self, RepairPlan};
use crate::settings;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, State};

fn stale_plan() -> String {
    tr("org.stale_plan", &[])
}
fn read_only_msg() -> String {
    tr("org.read_only", &[])
}

/// Path of the journal of a run; refuses run ids with characters other than `[0-9a-f-]`.
pub fn run_path(target: &Path, run_id: &str) -> Result<PathBuf, String> {
    let ok = !run_id.is_empty()
        && run_id
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-');
    if !ok {
        return Err(tr("org.invalid_run_id", &[]));
    }
    Ok(journal_dir(target).join(format!("{run_id}.jsonl")))
}

fn import_busy() -> String {
    tr("org.import_busy", &[])
}

/// Sets `organizer_busy` while the organizer works; see `claim_organizer`.
struct OrganizerBusy<'a>(&'a AppState);

impl std::fmt::Debug for OrganizerBusy<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OrganizerBusy")
    }
}

impl Drop for OrganizerBusy<'_> {
    fn drop(&mut self) {
        self.0.organizer_busy.store(false, Ordering::SeqCst);
        // The worker waits up to 30 s; let it continue right away.
        self.0.import.wake();
        // The metadata worker also waits while the organizer is busy.
        self.0.meta.wake();
    }
}

/// Marks the organizer as busy and refuses if the import is running. To be called AFTER taking the
/// library lock. First set the flag, then read `busy`; the worker does it the other way around
/// (first set `busy`, then read this flag), so at least one of the two sees the other.
fn claim_organizer(state: &AppState) -> Result<OrganizerBusy<'_>, String> {
    // Exclusive: a second execute/resume/undo (or double click) must not run alongside a running
    // run and must not clear that run's flag.
    if state
        .organizer_busy
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(tr("org.busy", &[]));
    }
    let claim = OrganizerBusy(state);
    if state.import.busy.load(Ordering::SeqCst) {
        return Err(import_busy());
    }
    // The flag is set: a running game refuses the organizer (the guard resets the flag).
    crate::play_commands::ensure_not_playing(state)?;
    Ok(claim)
}

fn organizer_target(state: &AppState) -> Result<PathBuf, String> {
    settings::load(&state.settings_dir)
        .organizer_target
        .ok_or_else(|| tr("org.no_run_yet", &[]))
}

/// Refuses a read-only library; `need_lib` additionally requires an opened library.
fn ensure_writable(
    state: &AppState,
    guard: &Option<Library>,
    need_lib: bool,
) -> Result<(), String> {
    match guard {
        Some(lib) if lib.read_only() => Err(read_only_msg()),
        Some(_) => Ok(()),
        None if need_lib => Err(missing_library_error(open_error_of(state).as_deref())),
        None => Ok(()),
    }
}

fn set_open_error(state: &AppState, e: Option<String>) {
    if let Ok(mut slot) = state.open_error.lock() {
        *slot = e;
    }
}

/// Opens the library at `path` in the state; `full` then does a full scan, otherwise a quick one.
/// Opening follows rename runs itself (`Library::open` -> `rename::reconcile_runs`), before the
/// scan.
fn reopen_at(
    state: &AppState,
    guard: &mut Option<Library>,
    path: &Path,
    full: bool,
) -> Result<(), String> {
    match open_library(path) {
        Ok(lib) => {
            *guard = Some(lib);
            set_open_error(state, None);
        }
        Err(e) => {
            *guard = None;
            set_open_error(state, Some(e.clone()));
            return Err(tr("org.reopen_failed", &[("error", &e)]));
        }
    }
    if let Some(lib) = guard.as_mut()
        && !lib.read_only()
    {
        let mode = if full {
            ScanMode::Full
        } else {
            ScanMode::Quick
        };
        lib.rescan_with(mode)
            .map_err(|e| tr("org.scan_failed", &[("error", &e.to_string())]))?;
    }
    Ok(())
}

/// Puts the library back at `path` without scanning; errors end up in `open_error`.
fn restore(state: &AppState, guard: &mut Option<Library>, path: &Path) {
    match open_library(path) {
        Ok(lib) => {
            *guard = Some(lib);
            set_open_error(state, None);
        }
        Err(e) => {
            *guard = None;
            set_open_error(state, Some(e));
        }
    }
}

fn save_library_path(state: &AppState, path: &Path) -> Result<(), String> {
    crate::commands::update_settings(state, |s| s.library_path = Some(path.to_path_buf()))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Did at least one version move (to `<target>\common`) succeed in this journal?
fn version_moved(journal_path: &Path) -> bool {
    let Ok(run) = load_run(journal_path) else {
        return false;
    };
    let common = run.target.join("common");
    run.entries.iter().any(|e| {
        matches!(e.state, journal::EntryState::Done { noop: false })
            && matches!(&e.action, Action::Move { to, .. } if to.starts_with(&common))
    })
}

/// Finishing after execute/resume: if a version was moved, the target becomes the library.
fn finish_forward(
    state: &AppState,
    guard: &mut Option<Library>,
    journal_path: &Path,
    target: &Path,
    previous_root: &Path,
) -> Result<(), String> {
    if version_moved(journal_path) {
        save_library_path(state, target)?;
        // Quick: the full scan (sizes) follows via "Full rescan"; this way the UI does not hang on
        // N/N and the finishing does not rewrite game.json.
        reopen_at(state, guard, target, false)
    } else {
        restore(state, guard, previous_root);
        Ok(())
    }
}

/// The `(old, new)` folder names of a rename run (empty for every other run).
fn renames_of(journal_path: &Path) -> Vec<(String, String)> {
    let Ok(run) = load_run(journal_path) else {
        return Vec::new();
    };
    if exec::merge_label(journal_path, &run.run_id) != "rename" {
        return Vec::new();
    }
    let actions: Vec<Action> = run.entries.iter().map(|e| e.action.clone()).collect();
    rename::pairs_of_actions(&run.target.join("common"), &actions)
}

/// Resuming or undoing a rename run: the same refusals as when executing (game is running or has an
/// open session, scraper busy with that game).
fn ensure_renames_idle(
    state: &AppState,
    guard: &Option<Library>,
    renames: &[(String, String)],
) -> Result<(), String> {
    let Some(lib) = guard.as_ref() else {
        return Ok(());
    };
    let blocker = rename_blocker(state, lib.root());
    for (old, new) in renames {
        for folder in [new, old] {
            if let Ok(Some(id)) = lib.game_id_by_folder(folder)
                && let Some(reason) = blocker(id, folder)
            {
                return Err(reason);
            }
        }
        // A session may still be under the other name: only check on folder name.
        if let Some(reason) = blocker(-1, old).or_else(|| blocker(-1, new)) {
            return Err(reason);
        }
    }
    Ok(())
}

pub fn do_plan(
    state: &AppState,
    target: &str,
    overrides: &PlanOverrides,
) -> Result<ReorgPlan, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err(tr("org.choose_target", &[]));
    }
    let target_path = Path::new(target);
    if !target_path.is_absolute() {
        return Err(tr("org.full_path", &[]));
    }
    if target_path.parent().is_none() {
        return Err(tr("org.not_drive_root", &[]));
    }
    let (source, prior) = {
        let guard = lock(state)?;
        ensure_writable(state, &guard, true)?;
        let lib = guard.as_ref().expect("bibliotheek aanwezig");
        if lib.layout() != Layout::Legacy {
            return Err(tr("org.already_organized", &[]));
        }
        (
            lib.root().to_path_buf(),
            lib.prior_index().map_err(|e| e.to_string())?,
        )
    };
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let plan = plan_reorganization(
        &source,
        target_path,
        &prior,
        overrides,
        &crate::commands::host_name(),
        &today,
        now_ts(),
    );
    *lock_plan(state) = Some(plan.clone());
    Ok(plan)
}

/// Makes a merge proposal for a folder with extracted games and stores it (under its id) for the
/// execution. Only reads; writes nothing.
pub fn do_merge_plan(
    state: &AppState,
    source: &str,
    overrides: &MergeOverrides,
) -> Result<MergePlan, String> {
    let source = source.trim();
    if source.is_empty() {
        return Err(tr("org.merge_choose_source", &[]));
    }
    let source_path = Path::new(source);
    if !source_path.is_absolute() {
        return Err(tr("org.merge_full_path", &[]));
    }
    if !source_path.is_dir() {
        return Err(tr("org.merge_not_a_folder", &[("path", source)]));
    }
    let library = {
        let guard = lock(state)?;
        ensure_writable(state, &guard, true)?;
        let lib = guard.as_ref().expect("bibliotheek aanwezig");
        if lib.layout() != Layout::Organized {
            return Err(tr("org.merge_needs_organized", &[]));
        }
        lib.root().to_path_buf()
    };
    let (existing, load_problems) =
        load_existing(&library.join("common")).map_err(|e| e.to_string())?;
    let mut plan = plan_merge(source_path, &library, &existing, overrides);
    for p in load_problems {
        let detail = tr(
            "org.merge_corrupt_game",
            &[("path", &p.dir.display().to_string())],
        );
        plan.problems
            .push(PlanProblem::Unreadable(format!("{detail}: {}", p.error)));
    }
    *crate::commands::lock_merge_plan(state) = Some(plan.clone());
    Ok(plan)
}

/// The stored merge proposal with this id (for the execution).
pub fn stored_merge_plan(state: &AppState, plan_id: &str) -> Result<MergePlan, String> {
    let guard = crate::commands::lock_merge_plan(state);
    match guard.as_ref() {
        Some(p) if p.id == plan_id => Ok(p.clone()),
        _ => Err(stale_plan()),
    }
}

fn stored_plan(state: &AppState, plan_id: &str) -> Result<ReorgPlan, String> {
    let guard = lock_plan(state);
    match guard.as_ref() {
        Some(p) if p.id == plan_id => Ok(p.clone()),
        _ => Err(stale_plan()),
    }
}

pub fn do_check(state: &AppState, plan_id: &str) -> Result<Vec<FailedAction>, String> {
    let plan = stored_plan(state, plan_id)?;
    Ok(exec::dry_run(&plan))
}

/// Adds a failed finishing (reopening/scanning) as a warning to the report: the moves already
/// happened, the report must not be lost.
fn with_finish_result(mut report: ExecReport, finish: Result<(), String>) -> ExecReport {
    if let Err(e) = finish {
        report.warnings.push(e);
    }
    report
}

fn persist_target(state: &AppState, target: &Path) -> Result<(), String> {
    crate::commands::update_settings(state, |s| s.organizer_target = Some(target.to_path_buf()))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn do_execute(
    state: &AppState,
    plan_id: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    let mut guard = lock(state)?;
    let _busy = claim_organizer(state)?;
    ensure_writable(state, &guard, true)?;
    let plan = stored_plan(state, plan_id)?;
    let previous_root = guard
        .as_ref()
        .map(|l| l.root().to_path_buf())
        .unwrap_or_default();
    // The proposal belongs to the current library and must still be executable.
    if !(is_within(&plan.source, &previous_root) && is_within(&previous_root, &plan.source)) {
        clear_plan(state);
        return Err(stale_plan());
    }
    if !exec::dry_run(&plan).is_empty() {
        return Err(stale_plan());
    }
    // Release handles on the old library while moving.
    *guard = None;
    let run_id = new_run_id(chrono::Local::now());
    let jp = run_path(&plan.target, &run_id)?;
    // The target is only saved once the journal exists (first progress or finishing).
    let mut persisted = false;
    let mut wrapped = |p: Progress| {
        if !persisted {
            persisted = persist_target(state, &plan.target).is_ok();
        }
        progress(p);
    };
    let result = exec::execute(&plan, &run_id, now_ts(), &mut wrapped);
    let mut report = match result {
        Ok(r) => r,
        Err(e) => {
            if jp.exists() {
                let _ = persist_target(state, &plan.target);
            }
            restore(state, &mut guard, &previous_root);
            return Err(e.to_string());
        }
    };
    if let Err(e) = persist_target(state, &plan.target) {
        report.warnings.push(e);
    }
    let finish = finish_forward(state, &mut guard, &jp, &plan.target, &previous_root);
    clear_plan(state);
    Ok(with_finish_result(report, finish))
}

/// Dry run of the stored merge proposal; writes nothing.
pub fn do_merge_check(state: &AppState, plan_id: &str) -> Result<Vec<FailedAction>, String> {
    let plan = stored_merge_plan(state, plan_id)?;
    Ok(merge_exec::merge_check(&plan, now_ts()))
}

/// Executes the merge proposal (move or copy, with journal), rescans the library and puts new games
/// in the metadata queue (if `autoMetadata` is on). Undoing goes via `do_undo` and the list
/// `do_runs`: the journal is in the library itself.
pub fn do_merge_execute(
    state: &AppState,
    plan_id: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    // Prepare under the library lock; then we release it (a copy of hours must not freeze the app).
    // `organizer_busy` stays set: import, organizer and a library switch wait.
    let (plan, _busy) = {
        let guard = lock(state)?;
        let busy = claim_organizer(state)?;
        ensure_writable(state, &guard, true)?;
        let plan = stored_merge_plan(state, plan_id)?;
        let root = guard
            .as_ref()
            .map(|l| l.root().to_path_buf())
            .unwrap_or_default();
        // The proposal belongs to the current library and must still be executable.
        if !(is_within(&plan.target, &root) && is_within(&root, &plan.target)) {
            clear_plan(state);
            return Err(stale_plan());
        }
        if plan.blocked() {
            return Err(exec::ExecError::Blocked(plan.problems.clone()).to_string());
        }
        if !merge_exec::merge_check(&plan, now_ts()).is_empty() {
            return Err(stale_plan());
        }
        (plan, busy)
    };
    state.merge_cancel.store(false, Ordering::SeqCst);
    let run_id = new_run_id(chrono::Local::now());
    // The target is only saved once the journal exists (first progress), so the list of earlier
    // runs knows this run.
    let mut persisted = false;
    let mut wrapped = |p: Progress| {
        if !persisted {
            persisted = persist_target(state, &plan.target).is_ok();
        }
        progress(p);
    };
    let ctl = exec::RunCtl {
        edit_lock: Some(&state.meta.edit),
        cancel: Some(&state.merge_cancel),
    };
    let result = merge_exec::merge_run(&plan, &run_id, now_ts(), ctl, &mut wrapped);
    let mut report = match result {
        Ok(r) => r,
        Err(e) => return Err(e.to_string()),
    };
    if !persisted && let Err(e) = persist_target(state, &plan.target) {
        report.warnings.push(e);
    }
    clear_plan(state);
    // Under the lock again: update and look up the new games.
    let mut ids: Vec<i64> = Vec::new();
    {
        let mut guard = lock(state)?;
        if let Some(lib) = guard.as_mut() {
            if let Err(e) = lib.rescan() {
                report
                    .warnings
                    .push(tr("org.scan_failed", &[("error", &e.to_string())]));
            }
            let mut seen: Vec<&str> = Vec::new();
            for item in plan
                .items
                .iter()
                .filter(|i| i.include && i.kind == crate::organizer::merge::MergeKind::NewGame)
            {
                let folder = item
                    .target
                    .as_deref()
                    .and_then(|t| t.parent())
                    .and_then(|g| g.file_name())
                    .and_then(|n| n.to_str());
                if let Some(f) = folder
                    && !seen.contains(&f)
                {
                    seen.push(f);
                    if let Ok(Some(id)) = lib.game_id_by_folder(f) {
                        ids.push(id);
                    }
                }
            }
        }
    }
    // Metadata search starts after placing, without the library lock.
    crate::scrape_commands::enqueue_after_import(state, &ids);
    Ok(report)
}

/// Proposal to repair a loose game folder (see `organizer::repair`). Only reads. `version_name`:
/// the user's edited name (empty or `None`: automatic).
pub fn do_repair_plan(
    state: &AppState,
    game_id: i64,
    version_name: Option<&str>,
) -> Result<RepairPlan, String> {
    let guard = lock(state)?;
    let lib = match guard.as_ref() {
        Some(l) => l,
        None => return Err(missing_library_error(open_error_of(state).as_deref())),
    };
    let game_dir = repair_game_dir(lib, game_id)?;
    let mut plan = repair::plan_repair(game_id, &game_dir, version_name);
    if crate::play_commands::ensure_not_playing(state).is_err() {
        plan.problems.push(tr("play.playing", &[]));
    }
    Ok(plan)
}

/// Proposal to clean up loose files next to the versions (only to `_attachments`).
pub fn do_tidy_plan(state: &AppState, game_id: i64) -> Result<RepairPlan, String> {
    let guard = lock(state)?;
    let lib = match guard.as_ref() {
        Some(l) => l,
        None => return Err(missing_library_error(open_error_of(state).as_deref())),
    };
    let game_dir = repair_game_dir(lib, game_id)?;
    Ok(repair::plan_tidy(game_id, &game_dir))
}

fn repair_game_dir(lib: &Library, game_id: i64) -> Result<PathBuf, String> {
    if lib.layout() != Layout::Organized {
        return Err(tr("repair.needs_organized", &[]));
    }
    lib.game_dir(game_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| tr("repair.no_game", &[]))
}

/// Executes the repair with journal (undo via `do_undo`), rescans and returns the report. Plans
/// again right before executing, so changes since the displayed proposal (and `game.json`) are not
/// lost.
pub fn do_repair_execute(
    state: &AppState,
    game_id: i64,
    version_name: Option<&str>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    loose_execute(state, game_id, version_name, false, progress)
}

/// Cleans up loose files next to the versions (only moving to `_attachments`, with journal; undoing
/// is possible via the earlier runs).
pub fn do_tidy_execute(
    state: &AppState,
    game_id: i64,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    loose_execute(state, game_id, None, true, progress)
}

fn loose_execute(
    state: &AppState,
    game_id: i64,
    version_name: Option<&str>,
    tidy: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    let (plan, library, _busy) = {
        let guard = lock(state)?;
        let busy = claim_organizer(state)?;
        ensure_writable(state, &guard, true)?;
        let lib = guard.as_ref().expect("bibliotheek aanwezig");
        let game_dir = repair_game_dir(lib, game_id)?;
        let plan = if tidy {
            repair::plan_tidy(game_id, &game_dir)
        } else {
            repair::plan_repair(game_id, &game_dir, version_name)
        };
        if plan.blocked() {
            return Err(plan.problems.join("; "));
        }
        let stale = if tidy {
            !repair::tidy_check(&plan).is_empty()
        } else {
            !repair::repair_check(&plan, now_ts()).is_empty()
        };
        if stale {
            return Err(stale_plan());
        }
        (plan, lib.root().to_path_buf(), busy)
    };
    let run_id = new_run_id(chrono::Local::now());
    // The target (the library) is only saved once the journal exists, so the list of earlier runs
    // knows this run and "undo" finds it.
    let mut persisted = false;
    let mut wrapped = |p: Progress| {
        if !persisted {
            persisted = persist_target(state, &library).is_ok();
        }
        progress(p);
    };
    let ctl = exec::RunCtl {
        edit_lock: Some(&state.meta.edit),
        cancel: None,
    };
    let mut report = if tidy {
        repair::tidy_run(&plan, &run_id, now_ts(), ctl, &mut wrapped)
    } else {
        repair::repair_run(&plan, &run_id, now_ts(), ctl, &mut wrapped)
    }
    .map_err(|e| e.to_string())?;
    if !persisted && let Err(e) = persist_target(state, &library) {
        report.warnings.push(e);
    }
    let mut guard = lock(state)?;
    if let Some(lib) = guard.as_mut()
        && let Err(e) = lib.rescan()
    {
        report
            .warnings
            .push(tr("org.scan_failed", &[("error", &e.to_string())]));
    }
    Ok(report)
}

/// Per game a reason (already translated) why the folder may not be renamed now: the game is
/// running or waiting (tracker, also a session still being recorded), a session file of it is open
/// (otherwise recording later would use the old folder name), or the scraper is working on it.
fn rename_blocker<'a>(
    state: &'a AppState,
    lib: &Path,
) -> impl Fn(i64, &str) -> Option<String> + 'a {
    let same = |a: &Path, b: &Path| is_within(a, b) && is_within(b, a);
    let live: Vec<String> = state
        .play
        .tracker
        .views()
        .into_iter()
        .filter(|v| same(&v.library, lib))
        .map(|v| v.game_folder)
        .collect();
    let on_disk: Vec<String> = crate::play::session::load_sessions(lib)
        .map(|(ok, _)| ok.into_iter().map(|r| r.game_folder).collect())
        .unwrap_or_default();
    move |id, folder| {
        let is = |l: &Vec<String>| l.iter().any(|f| f.eq_ignore_ascii_case(folder));
        if is(&live) {
            Some(tr("rename.skip_playing", &[]))
        } else if state.meta.is_running(id) {
            Some(tr("rename.skip_scraping", &[]))
        } else if is(&on_disk) {
            Some(tr("rename.skip_session", &[]))
        } else {
            None
        }
    }
}

fn rename_library(guard: &Option<Library>, state: &AppState) -> Result<PathBuf, String> {
    let lib = match guard.as_ref() {
        Some(l) => l,
        None => return Err(missing_library_error(open_error_of(state).as_deref())),
    };
    if lib.layout() != Layout::Organized {
        return Err(tr("rename.needs_organized", &[]));
    }
    Ok(lib.root().to_path_buf())
}

/// Proposal to rename game folders to their title: the games in `game_ids`, or (`all_rj`) all games
/// with a placeholder folder name with an RJ code and a real title. Only reads.
pub fn do_rename_plan(
    state: &AppState,
    game_ids: Option<Vec<i64>>,
    all_rj: bool,
) -> Result<RenamePlan, String> {
    let guard = lock(state)?;
    let root = rename_library(&guard, state)?;
    let lib = guard.as_ref().expect("bibliotheek aanwezig");
    let select = if all_rj {
        Select::AllRj
    } else {
        Select::Ids(game_ids.unwrap_or_default())
    };
    let games = lib.game_folders().map_err(|e| e.to_string())?;
    let blocker = rename_blocker(state, &root);
    let mut plan = rename::plan_rename(&root, &games, &select, &blocker);
    if lib.read_only() {
        plan.problems.push(read_only_msg());
    }
    if state.organizer_busy.load(Ordering::SeqCst) {
        plan.problems.push(tr("org.busy", &[]));
    }
    if crate::organizer::merge::unfinished_run(&root) {
        plan.problems.push(tr("repair.unfinished_run", &[]));
    }
    if crate::play_commands::ensure_not_playing(state).is_err() {
        plan.problems.push(tr("play.playing", &[]));
    }
    Ok(plan)
}

/// What the user confirmed: the game and the target folder from the displayed proposal.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameRequest {
    pub game_id: i64,
    pub to: String,
}

/// Executes the rename with journal (undo via `do_undo`). Plans again right before executing and
/// refuses (stale) if a target name has changed in the meantime. Afterwards the index (same ids),
/// save proposals, scraper cache and queue follow the new name.
pub fn do_rename_execute(
    state: &AppState,
    requests: &[RenameRequest],
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    let (items, root, _busy) = {
        let guard = lock(state)?;
        let busy = claim_organizer(state)?;
        ensure_writable(state, &guard, true)?;
        let root = rename_library(&guard, state)?;
        let lib = guard.as_ref().expect("bibliotheek aanwezig");
        if crate::organizer::merge::unfinished_run(&root) {
            return Err(tr("repair.unfinished_run", &[]));
        }
        let ids: Vec<i64> = requests.iter().map(|r| r.game_id).collect();
        let games = lib.game_folders().map_err(|e| e.to_string())?;
        let blocker = rename_blocker(state, &root);
        let plan = rename::plan_rename(&root, &games, &Select::Ids(ids), &blocker);
        let mut items: Vec<RenameItem> = Vec::new();
        for r in requests {
            match plan.items.iter().find(|i| i.game_id == r.game_id) {
                Some(i) if i.to == r.to => items.push(i.clone()),
                _ => {
                    return Err(plan
                        .skipped
                        .iter()
                        .find(|s| s.game_id == r.game_id)
                        .map(|s| s.reason.clone())
                        .unwrap_or_else(|| tr("rename.stale", &[])));
                }
            }
        }
        if items.is_empty() {
            return Err(tr("rename.nothing", &[]));
        }
        if !rename::rename_check(&root, &items).is_empty() {
            return Err(tr("rename.stale", &[]));
        }
        (items, root, busy)
    };
    let run_id = new_run_id(chrono::Local::now());
    // The library is only saved once the journal exists, so the list of earlier runs knows this run
    // and "undo" finds it.
    let mut persisted = false;
    let mut wrapped = |p: Progress| {
        if !persisted {
            persisted = persist_target(state, &root).is_ok();
        }
        progress(p);
    };
    let ctl = exec::RunCtl {
        edit_lock: Some(&state.meta.edit),
        cancel: None,
    };
    let mut report = rename::rename_run(&root, &items, &run_id, now_ts(), ctl, &mut wrapped)
        .map_err(|e| e.to_string())?;
    if !persisted && let Err(e) = persist_target(state, &root) {
        report.warnings.push(e);
    }
    // The folders are already renamed: a failed slot here does not fail the run. The index then
    // follows on the next opening of the library (`rename::reconcile_runs`).
    match lock(state) {
        Ok(mut guard) => {
            if let Some(lib) = guard.as_mut() {
                report
                    .warnings
                    .extend(rename::reconcile_runs(lib, &|l, f, t| {
                        state.play.rename_proposal(l, f, t)
                    }));
                if let Err(e) = lib.rescan() {
                    report
                        .warnings
                        .push(tr("org.scan_failed", &[("error", &e.to_string())]));
                }
            }
        }
        Err(e) => report.warnings.push(e),
    }
    crate::scrape::worker::sync_queue(state);
    Ok(report)
}

/// Asks a running "Add folder" execution to stop after the current item.
pub fn do_merge_cancel(state: &AppState) {
    state.merge_cancel.store(true, Ordering::SeqCst);
}

/// Marks an unrecoverable merge run (mode missing) as closed; only writes a journal line.
pub fn do_abandon(state: &AppState, run_id: &str) -> Result<(), String> {
    let target = organizer_target(state)?;
    let jp = run_path(&target, run_id)?;
    let guard = lock(state)?;
    let _busy = claim_organizer(state)?;
    ensure_writable(state, &guard, false)?;
    exec::abandon(&jp, now_ts()).map_err(|e| e.to_string())
}

pub fn do_runs(state: &AppState) -> Result<Vec<RunSummary>, String> {
    let Some(target) = settings::load(&state.settings_dir).organizer_target else {
        return Ok(Vec::new());
    };
    let runs = list_runs(&journal_dir(&target)).map_err(|e| e.to_string())?;
    let dir = journal_dir(&target);
    Ok(runs
        .iter()
        .map(|r| {
            let mut s = r.summary();
            if r.source == r.target {
                s.merge = Some(
                    exec::merge_label(&dir.join(format!("{}.jsonl", r.run_id)), &r.run_id)
                        .to_string(),
                );
            }
            s
        })
        .collect())
}

pub fn do_resume(
    state: &AppState,
    run_id: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    let target = organizer_target(state)?;
    let jp = run_path(&target, run_id)?;
    let mut guard = lock(state)?;
    let _busy = claim_organizer(state)?;
    ensure_writable(state, &guard, false)?;
    ensure_renames_idle(state, &guard, &renames_of(&jp))?;
    let previous_root = match guard.as_ref() {
        Some(l) => l.root().to_path_buf(),
        None => settings::load(&state.settings_dir)
            .library_path
            .unwrap_or_else(|| target.clone()),
    };
    *guard = None;
    // Deliberately without `meta.edit`: we hold the library lock and the scraper takes those two in
    // the reverse order (deadlock). A concurrent scraper write can therefore not be serialized; the
    // merge manifest writer does re-read `game.json` and merges.
    let report = match exec::resume(&jp, now_ts(), progress) {
        Ok(r) => r,
        Err(e) => {
            restore(state, &mut guard, &previous_root);
            return Err(e.to_string());
        }
    };
    let finish = finish_forward(state, &mut guard, &jp, &target, &previous_root);
    drop(guard);
    if !renames_of(&jp).is_empty() {
        crate::scrape::worker::sync_queue(state);
    }
    Ok(with_finish_result(report, finish))
}

pub fn do_undo(
    state: &AppState,
    run_id: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, String> {
    let target = organizer_target(state)?;
    let jp = run_path(&target, run_id)?;
    let source = load_run(&jp).map_err(|e| e.to_string())?.source;
    let renames = renames_of(&jp);
    let mut guard = lock(state)?;
    let _busy = claim_organizer(state)?;
    ensure_writable(state, &guard, false)?;
    ensure_renames_idle(state, &guard, &renames)?;
    let previous_root = match guard.as_ref() {
        Some(l) => l.root().to_path_buf(),
        None => settings::load(&state.settings_dir)
            .library_path
            .unwrap_or_else(|| target.clone()),
    };
    *guard = None;
    // Without `meta.edit`: see `do_resume` (lock order library -> edit would reverse).
    let report = match exec::undo(&jp, now_ts(), progress) {
        Ok(r) => r,
        Err(e) => {
            restore(state, &mut guard, &previous_root);
            return Err(e.to_string());
        }
    };
    // A rename run is in the own library: also with a partial undo the index and the caches must
    // follow the folders that are already back.
    let finish = if report.failed.is_empty() || !renames.is_empty() {
        save_library_path(state, &source)
            .and_then(|()| reopen_at(state, &mut guard, &source, false))
    } else {
        restore(state, &mut guard, &previous_root);
        Ok(())
    };
    drop(guard);
    if !renames.is_empty() {
        crate::scrape::worker::sync_queue(state);
    }
    Ok(with_finish_result(report, finish))
}

fn emitter(app: AppHandle) -> impl FnMut(Progress) {
    move |p| {
        let _ = app.emit("organizer-progress", p);
    }
}

#[tauri::command]
pub async fn organizer_plan(
    state: State<'_, SharedState>,
    target: String,
    overrides: PlanOverrides,
) -> Result<ReorgPlan, String> {
    blocking(&state, move |state| do_plan(state, &target, &overrides)).await
}

#[tauri::command]
pub async fn merge_plan(
    state: State<'_, SharedState>,
    source: String,
    overrides: MergeOverrides,
) -> Result<MergePlan, String> {
    blocking(&state, move |state| {
        do_merge_plan(state, &source, &overrides)
    })
    .await
}

#[tauri::command]
pub async fn organizer_check(
    state: State<'_, SharedState>,
    plan_id: String,
) -> Result<Vec<FailedAction>, String> {
    blocking(&state, move |state| do_check(state, &plan_id)).await
}

#[tauri::command]
pub async fn organizer_execute(
    app: AppHandle,
    state: State<'_, SharedState>,
    plan_id: String,
) -> Result<ExecReport, String> {
    blocking(&state, move |state| {
        do_execute(state, &plan_id, &mut emitter(app))
    })
    .await
}

#[tauri::command]
pub async fn merge_check(
    state: State<'_, SharedState>,
    plan_id: String,
) -> Result<Vec<FailedAction>, String> {
    blocking(&state, move |state| do_merge_check(state, &plan_id)).await
}

#[tauri::command]
pub async fn merge_execute(
    app: AppHandle,
    state: State<'_, SharedState>,
    plan_id: String,
) -> Result<ExecReport, String> {
    let handle = app.clone();
    let report = blocking(&state, move |state| {
        do_merge_execute(state, &plan_id, &mut emitter(app))
    })
    .await?;
    crate::import_commands::emit_library_changed(&handle);
    Ok(report)
}

#[tauri::command]
pub async fn repair_plan(
    state: State<'_, SharedState>,
    game_id: i64,
    version_name: Option<String>,
) -> Result<RepairPlan, String> {
    blocking(&state, move |state| {
        do_repair_plan(state, game_id, version_name.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn repair_execute(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    version_name: Option<String>,
) -> Result<ExecReport, String> {
    let handle = app.clone();
    let report = blocking(&state, move |state| {
        do_repair_execute(state, game_id, version_name.as_deref(), &mut emitter(app))
    })
    .await?;
    crate::import_commands::emit_library_changed(&handle);
    Ok(report)
}

#[tauri::command]
pub async fn rename_plan(
    state: State<'_, SharedState>,
    game_ids: Option<Vec<i64>>,
    all_rj: bool,
) -> Result<RenamePlan, String> {
    blocking(&state, move |state| do_rename_plan(state, game_ids, all_rj)).await
}

#[tauri::command]
pub async fn rename_execute(
    app: AppHandle,
    state: State<'_, SharedState>,
    items: Vec<RenameRequest>,
) -> Result<ExecReport, String> {
    let handle = app.clone();
    let report = blocking(&state, move |state| {
        do_rename_execute(state, &items, &mut emitter(app))
    })
    .await?;
    crate::import_commands::emit_library_changed(&handle);
    Ok(report)
}

#[tauri::command]
pub async fn merge_cancel(state: State<'_, SharedState>) -> Result<(), String> {
    // No `blocking`: the execution is still running and keeps the worker busy.
    let state = state.inner().clone();
    do_merge_cancel(&state);
    Ok(())
}

#[tauri::command]
pub async fn merge_classify_drop(
    paths: Vec<String>,
) -> Result<crate::organizer::merge::DropClass, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        crate::organizer::merge::classify_dropped(&paths)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn organizer_abandon(
    state: State<'_, SharedState>,
    run_id: String,
) -> Result<(), String> {
    blocking(&state, move |state| do_abandon(state, &run_id)).await
}

#[tauri::command]
pub async fn organizer_runs(state: State<'_, SharedState>) -> Result<Vec<RunSummary>, String> {
    blocking(&state, do_runs).await
}

#[tauri::command]
pub async fn organizer_resume(
    app: AppHandle,
    state: State<'_, SharedState>,
    run_id: String,
) -> Result<ExecReport, String> {
    blocking(&state, move |state| {
        do_resume(state, &run_id, &mut emitter(app))
    })
    .await
}

#[tauri::command]
pub async fn organizer_undo(
    app: AppHandle,
    state: State<'_, SharedState>,
    run_id: String,
) -> Result<ExecReport, String> {
    blocking(&state, move |state| {
        do_undo(state, &run_id, &mut emitter(app))
    })
    .await
}

#[tauri::command]
pub async fn tidy_plan(state: State<'_, SharedState>, game_id: i64) -> Result<RepairPlan, String> {
    blocking(&state, move |state| do_tidy_plan(state, game_id)).await
}

#[tauri::command]
pub async fn tidy_execute(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
) -> Result<ExecReport, String> {
    let handle = app.clone();
    let report = blocking(&state, move |state| {
        do_tidy_execute(state, game_id, &mut emitter(app))
    })
    .await?;
    crate::import_commands::emit_library_changed(&handle);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_messages_for_organizer() {
        use crate::i18n::{Lang, tr_in};
        assert_eq!(
            tr_in(Lang::En, "org.stale_plan", &[]),
            "The proposal is out of date; create a new one"
        );
        assert_eq!(
            tr_in(
                Lang::En,
                "exec.changed_copy_kept",
                &[("path", "a"), ("copy", "b")]
            ),
            "a was modified; copy kept as b"
        );
    }
    use crate::fixtures::make_messy_library;
    use std::collections::BTreeSet;
    use std::fs;

    #[test]
    fn run_path_accepteert_geldig_id_en_weigert_injectie() {
        let t = Path::new(r"D:\Doel");
        assert_eq!(
            run_path(t, "20261130-142501-7f3a").unwrap(),
            t.join(".launcher")
                .join("journal")
                .join("20261130-142501-7f3a.jsonl")
        );
        assert!(run_path(t, "..\\x").is_err());
        assert!(run_path(t, "a/b").is_err());
        assert!(run_path(t, "").is_err());
        assert!(run_path(t, "ABC").is_err());
    }

    fn tree(root: &Path) -> BTreeSet<String> {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeSet<String>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().to_string();
                if rel.starts_with(".launcher") {
                    continue;
                }
                out.insert(rel);
                if p.is_dir() {
                    walk(&p, root, out);
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(root, root, &mut out);
        out
    }

    fn state_with(settings_dir: &Path, source: &Path) -> AppState {
        settings::save(
            settings_dir,
            &settings::Settings {
                library_path: Some(source.to_path_buf()),
                ..Default::default()
            },
        )
        .unwrap();
        AppState::new(
            settings_dir.to_path_buf(),
            Some(open_library(source).unwrap()),
            None,
        )
    }

    /// Library with one game `folder` (title `title`, play time 777, attachment, version 1.0).
    fn rename_lab(folder: &str, title: &str) -> (tempfile::TempDir, PathBuf, AppState) {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        fs::create_dir_all(&cfg).unwrap();
        let g = lib.join("common").join(folder);
        fs::create_dir_all(g.join("1.0")).unwrap();
        fs::write(g.join("1.0").join("Game.exe"), "x").unwrap();
        fs::create_dir_all(g.join("_attachments")).unwrap();
        fs::write(g.join("_attachments").join("guide.pdf"), "pdf").unwrap();
        let mut m: crate::manifest::GameManifest = serde_json::from_str(
            &crate::fixtures::game_json("g-1", title, "1.0", crate::model::Engine::Unknown),
        )
        .unwrap();
        m.playtime_secs = 777;
        fs::write(g.join("game.json"), crate::manifest::to_json(&m)).unwrap();
        let state = state_with(&cfg, &lib);
        lock(&state).unwrap().as_mut().unwrap().rescan().unwrap();
        (base, lib, state)
    }

    fn only_game(state: &AppState) -> (i64, i64) {
        let g = lock(state).unwrap();
        let games = g.as_ref().unwrap().games().unwrap();
        assert_eq!(games.len(), 1);
        (games[0].id, games[0].versions[0].id)
    }

    #[test]
    fn rename_moves_and_rescans_keeps_playtime_and_attachments() {
        let (_b, lib, state) = rename_lab("[Kimochi] RJ01386981", "Mama Tomo");
        let (gid, vid) = only_game(&state);
        let plan = do_rename_plan(&state, Some(vec![gid]), false).unwrap();
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert_eq!(plan.items[0].to, "Mama Tomo");
        // Cache and save proposal under the old name.
        let cdir = crate::scrape::worker::cache_dir(&lib).join("candidates");
        fs::create_dir_all(&cdir).unwrap();
        fs::write(cdir.join("[Kimochi] RJ01386981.json"), "{}").unwrap();
        let req = [RenameRequest {
            game_id: gid,
            to: "Mama Tomo".into(),
        }];
        let rep = do_rename_execute(&state, &req, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let new = lib.join("common").join("Mama Tomo");
        assert!(new.join("_attachments").join("guide.pdf").is_file());
        assert!(!lib.join("common").join("[Kimochi] RJ01386981").exists());
        assert!(cdir.join("Mama Tomo.json").is_file());
        // Same game and version id, play time kept, new folder in the index.
        assert_eq!(only_game(&state), (gid, vid));
        let g = lock(&state).unwrap();
        let lib_ref = g.as_ref().unwrap();
        assert_eq!(lib_ref.game_dir(gid).unwrap().unwrap(), new);
        assert_eq!(lib_ref.games().unwrap()[0].playtime_secs, 777);
        assert_eq!(
            lib_ref.manifest_of(gid).unwrap().unwrap().external_ids["rj"],
            "RJ01386981"
        );
        drop(g);
        // A second rename run of the same game: nothing left to do.
        let again = do_rename_plan(&state, Some(vec![gid]), false).unwrap();
        assert!(again.items.is_empty());
    }

    #[test]
    fn undo_restores_folder_and_index() {
        let (_b, lib, state) = rename_lab("[Kimochi] RJ01386981", "Mama Tomo");
        let (gid, vid) = only_game(&state);
        let req = [RenameRequest {
            game_id: gid,
            to: "Mama Tomo".into(),
        }];
        let rep = do_rename_execute(&state, &req, &mut |_| {}).unwrap();
        let runs = do_runs(&state).unwrap();
        assert_eq!(runs[0].merge.as_deref(), Some("rename"));
        let rep2 = do_undo(&state, &rep.run_id, &mut |_| {}).unwrap();
        assert!(rep2.failed.is_empty(), "{:?}", rep2.failed);
        assert!(
            lib.join("common/[Kimochi] RJ01386981/1.0/Game.exe")
                .is_file()
        );
        assert!(!lib.join("common/Mama Tomo").exists());
        assert_eq!(only_game(&state), (gid, vid));
        let g = lock(&state).unwrap();
        assert_eq!(
            g.as_ref().unwrap().game_dir(gid).unwrap().unwrap(),
            lib.join("common").join("[Kimochi] RJ01386981")
        );
    }

    #[test]
    fn refused_while_running_busy_unfinished_or_read_only() {
        let (_b, lib, state) = rename_lab("Old", "New");
        let (gid, _) = only_game(&state);
        let req = [RenameRequest {
            game_id: gid,
            to: "New".into(),
        }];
        // A running (waiting) session of this game.
        let rec = crate::play::session::sample("20261203-120000-0001", &lib);
        let rec = crate::play::session::SessionRecord {
            game_folder: "Old".into(),
            ..rec
        };
        state.play.tracker.add_waiting(
            rec.clone(),
            Box::new(crate::play::proc::FakeProbe::default()),
            0,
            None,
        );
        let plan = do_rename_plan(&state, Some(vec![gid]), false).unwrap();
        assert!(plan.items.is_empty());
        assert_eq!(plan.skipped[0].reason, tr("rename.skip_playing", &[]));
        assert!(plan.problems.contains(&tr("play.playing", &[])));
        assert_eq!(
            do_rename_execute(&state, &req, &mut |_| {}).unwrap_err(),
            tr("play.playing", &[])
        );
        assert!(lib.join("common/Old").is_dir());
        state.play.tracker.cancel_waiting(&rec.id).unwrap();
        // A leftover session file of this game.
        crate::play::session::write_session(&lib, &rec).unwrap();
        let plan = do_rename_plan(&state, Some(vec![gid]), false).unwrap();
        assert_eq!(plan.skipped[0].reason, tr("rename.skip_session", &[]));
        crate::play::session::remove_session(&lib, &rec.id).unwrap();
        // Organizer busy.
        state.organizer_busy.store(true, Ordering::SeqCst);
        assert_eq!(
            do_rename_execute(&state, &req, &mut |_| {}).unwrap_err(),
            tr("org.busy", &[])
        );
        state.organizer_busy.store(false, Ordering::SeqCst);
        // Unfinished run.
        let j = journal_dir(&lib);
        fs::create_dir_all(&j).unwrap();
        let mut jr = journal::Journal::create(&j, "20261203-110000-aaaa").unwrap();
        jr.append(&journal::Record::Begin {
            run_id: "20261203-110000-aaaa".into(),
            source: lib.clone(),
            target: lib.clone(),
            started_at: 1,
            total: 1,
        })
        .unwrap();
        let plan = do_rename_plan(&state, Some(vec![gid]), false).unwrap();
        assert!(plan.problems.contains(&tr("repair.unfinished_run", &[])));
        assert_eq!(
            do_rename_execute(&state, &req, &mut |_| {}).unwrap_err(),
            tr("repair.unfinished_run", &[])
        );
        assert!(lib.join("common/Old").is_dir());
    }

    #[test]
    fn open_reconciles_a_finished_rename_run_and_keeps_ids() {
        let (_b, lib, state) = rename_lab("[Kimochi] RJ01386981", "Mama Tomo");
        let (gid, vid) = only_game(&state);
        let cdir = crate::scrape::worker::cache_dir(&lib);
        fs::create_dir_all(cdir.join("candidates")).unwrap();
        fs::write(cdir.join("candidates/[Kimochi] RJ01386981.json"), "{}").unwrap();
        fs::write(
            cdir.join("queue.json"),
            r#"{"jobs":["[Kimochi] RJ01386981"]}"#,
        )
        .unwrap();
        // Crash after `End`, before updating the index: only the run itself happened.
        let items = vec![RenameItem {
            game_id: gid,
            title: "Mama Tomo".into(),
            from: "[Kimochi] RJ01386981".into(),
            to: "Mama Tomo".into(),
        }];
        let run_id = "20261203-120000-bbbb";
        rename::rename_run(
            &lib,
            &items,
            run_id,
            1,
            exec::RunCtl::default(),
            &mut |_| {},
        )
        .unwrap();
        drop(state);
        for _ in 0..2 {
            // Second time: idempotent.
            let mut l = open_library(&lib).unwrap();
            l.rescan().unwrap();
            let games = l.games().unwrap();
            assert_eq!(games.len(), 1);
            assert_eq!((games[0].id, games[0].versions[0].id), (gid, vid));
            assert_eq!(
                l.game_dir(gid).unwrap().unwrap(),
                lib.join("common").join("Mama Tomo")
            );
        }
        assert!(
            journal_dir(&lib)
                .join(format!("{run_id}.reconciled"))
                .is_file()
        );
        assert!(cdir.join("candidates/Mama Tomo.json").is_file());
        assert!(
            fs::read_to_string(cdir.join("queue.json"))
                .unwrap()
                .contains("Mama Tomo")
        );
    }

    #[test]
    fn undo_is_refused_while_the_game_has_an_open_session() {
        let (_b, lib, state) = rename_lab("Old", "New");
        let (gid, _) = only_game(&state);
        let req = [RenameRequest {
            game_id: gid,
            to: "New".into(),
        }];
        let rep = do_rename_execute(&state, &req, &mut |_| {}).unwrap();
        let rec = crate::play::session::SessionRecord {
            game_folder: "New".into(),
            ..crate::play::session::sample("20261203-130000-0002", &lib)
        };
        crate::play::session::write_session(&lib, &rec).unwrap();
        assert_eq!(
            do_undo(&state, &rep.run_id, &mut |_| {}).unwrap_err(),
            tr("rename.skip_session", &[])
        );
        assert!(lib.join("common/New").is_dir());
        crate::play::session::remove_session(&lib, &rec.id).unwrap();
        assert!(do_undo(&state, &rep.run_id, &mut |_| {}).is_ok());
        assert!(lib.join("common/Old").is_dir());
    }

    #[test]
    fn stale_target_is_refused() {
        let (_b, lib, state) = rename_lab("Old", "New");
        let (gid, _) = only_game(&state);
        let req = [RenameRequest {
            game_id: gid,
            to: "Something Else".into(),
        }];
        assert_eq!(
            do_rename_execute(&state, &req, &mut |_| {}).unwrap_err(),
            tr("rename.stale", &[])
        );
        assert!(lib.join("common/Old").is_dir());
    }

    #[test]
    fn bulk_plan_lists_only_rj_placeholder_folders() {
        let (_b, _lib, state) = rename_lab("[Kimochi] RJ01386981", "Mama Tomo");
        let plan = do_rename_plan(&state, None, true).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].to, "Mama Tomo");
        let (_b2, _l2, state2) = rename_lab("Monster Girl Town", "Monster Girl Town!");
        assert!(
            do_rename_plan(&state2, None, true)
                .unwrap()
                .items
                .is_empty()
        );
    }

    #[test]
    fn merge_plan_is_stored_by_id_and_checks_input() {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        let src = base.path().join("src");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(lib.join("common")).unwrap();
        crate::test_support::make_tree(&src, &["Beta v0.5/Beta.exe"]);
        let state = state_with(&cfg, &lib);
        let ov = MergeOverrides::default();
        assert_eq!(
            do_merge_plan(&state, " ", &ov).unwrap_err(),
            tr("org.merge_choose_source", &[])
        );
        assert_eq!(
            do_merge_plan(&state, "rel", &ov).unwrap_err(),
            tr("org.merge_full_path", &[])
        );
        let plan = do_merge_plan(&state, src.to_str().unwrap(), &ov).unwrap();
        assert_eq!(plan.items.len(), 1, "{:#?}", plan.items);
        assert_eq!(stored_merge_plan(&state, &plan.id).unwrap(), plan);
        assert_eq!(stored_merge_plan(&state, "nope").unwrap_err(), stale_plan());
        // Only read: the library is unchanged.
        assert!(fs::read_dir(lib.join("common")).unwrap().next().is_none());
        clear_plan(&state);
        assert!(stored_merge_plan(&state, &plan.id).is_err());
    }

    #[test]
    fn merge_execute_rescans_queues_metadata_and_can_be_undone() {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        let src = base.path().join("src");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(lib.join("common")).unwrap();
        crate::test_support::make_tree(&src, &["Beta v0.5/Beta.exe"]);
        let state = state_with(&cfg, &lib);
        crate::commands::update_settings(&state, |s| s.auto_metadata = true).unwrap();
        let plan =
            do_merge_plan(&state, src.to_str().unwrap(), &MergeOverrides::default()).unwrap();
        assert!(do_merge_check(&state, &plan.id).unwrap().is_empty());
        let report = do_merge_execute(&state, &plan.id, &mut |_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(lib.join("common/Beta/0.5/Beta.exe").is_file());
        assert!(!src.join("Beta v0.5").exists());
        // Rescan: the game is in the library, and only new games go to metadata.
        let ids = {
            let g = lock(&state).unwrap();
            let games = g.as_ref().unwrap().games().unwrap();
            assert_eq!(games.len(), 1);
            vec![games[0].id]
        };
        assert_eq!(state.meta.queued(), ids);
        // The proposal is consumed; the journal is in the list of earlier runs.
        assert!(stored_merge_plan(&state, &plan.id).is_err());
        let runs = do_runs(&state).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, report.run_id);
        assert_eq!(runs[0].merge.as_deref(), Some("move"));
        let undo = do_undo(&state, &report.run_id, &mut |_| {}).unwrap();
        assert!(undo.failed.is_empty(), "{:?}", undo.failed);
        assert!(src.join("Beta v0.5/Beta.exe").is_file());
        assert!(!lib.join("common/Beta").exists());
        assert!(
            lock(&state)
                .unwrap()
                .as_ref()
                .unwrap()
                .games()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn tidy_plans_and_executes_loose_files_next_to_versions() {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        fs::create_dir_all(&cfg).unwrap();
        crate::test_support::make_tree(
            &lib.join("common").join("N"),
            &["v0.5/N.exe", "v0.6/N.exe", "Setup.exe"],
        );
        let state = state_with(&cfg, &lib);
        let game = {
            let mut g = lock(&state).unwrap();
            g.as_mut().unwrap().rescan().unwrap();
            g.as_ref().unwrap().games().unwrap().remove(0)
        };
        assert!(game.loose_beside_versions && !game.loose_files);
        // Repairing is not an option here.
        assert!(do_repair_plan(&state, game.id, None).unwrap().blocked());
        let plan = do_tidy_plan(&state, game.id).unwrap();
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let report = do_tidy_execute(&state, game.id, &mut |_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(lib.join("common/N/_attachments/Setup.exe").is_file());
        assert!(lib.join("common/N/v0.5/N.exe").is_file());
        let g = lock(&state).unwrap();
        let games = g.as_ref().unwrap().games().unwrap();
        assert_eq!(games[0].versions.len(), 2);
        assert!(!games[0].loose_beside_versions);
    }

    #[test]
    fn repair_flags_plans_executes_and_undoes_a_loose_game_folder() {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        fs::create_dir_all(&cfg).unwrap();
        crate::test_support::make_tree(
            &lib.join("common").join("Heartful Maman"),
            &[
                "Maman.exe",
                "Maman.ain",
                "MamanCG.afa",
                "Data/a.bin",
                "Manual/index.html",
                "Heartful Maman.rar",
            ],
        );
        fs::write(lib.join("common/Heartful Maman/Version.txt"), "1.00").unwrap();
        let state = state_with(&cfg, &lib);
        let game = {
            let mut g = lock(&state).unwrap();
            g.as_mut().unwrap().rescan().unwrap();
            g.as_ref().unwrap().games().unwrap().remove(0)
        };
        assert!(game.loose_files && game.needs_attention);
        let plan = do_repair_plan(&state, game.id, None).unwrap();
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert_eq!(plan.version_name, "1.00");
        assert_eq!(
            do_repair_plan(&state, 99999, None).unwrap_err(),
            tr("repair.no_game", &[])
        );
        // Busy: a running organizer run refuses.
        let claim = claim_organizer(&state).unwrap();
        assert_eq!(
            do_repair_execute(&state, game.id, None, &mut |_| {}).unwrap_err(),
            tr("org.busy", &[])
        );
        drop(claim);
        let report = do_repair_execute(&state, game.id, Some("1.00"), &mut |_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(lib.join("common/Heartful Maman/1.00/Maman.exe").is_file());
        assert!(
            lib.join("common/Heartful Maman/_attachments/Heartful Maman.rar")
                .is_file()
        );
        {
            let g = lock(&state).unwrap();
            let games = g.as_ref().unwrap().games().unwrap();
            assert_eq!(games.len(), 1);
            assert_eq!(games[0].versions.len(), 1);
            assert!(!games[0].loose_files && !games[0].needs_attention);
        }
        let runs = do_runs(&state).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].merge.as_deref(), Some("repair"));
        let undo = do_undo(&state, &report.run_id, &mut |_| {}).unwrap();
        assert!(undo.failed.is_empty(), "{:?}", undo.failed);
        assert!(lib.join("common/Heartful Maman/Maman.exe").is_file());
        assert!(!lib.join("common/Heartful Maman/1.00").exists());
    }

    #[test]
    fn organizer_claim_is_exclusive_and_flag_survives_a_refused_second_claim() {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(lib.join("common")).unwrap();
        let state = state_with(&cfg, &lib);
        let first = claim_organizer(&state).unwrap();
        assert_eq!(claim_organizer(&state).unwrap_err(), tr("org.busy", &[]));
        // The refused attempt did not clear the flag of the running run.
        assert!(state.organizer_busy.load(Ordering::SeqCst));
        assert_eq!(
            crate::commands::ensure_organizer_idle(&state).unwrap_err(),
            tr("org.busy", &[])
        );
        // Also execute/resume/undo refuse while the first one is running.
        assert!(do_merge_execute(&state, "nope", &mut |_| {}).is_err());
        assert!(state.organizer_busy.load(Ordering::SeqCst));
        drop(first);
        assert!(!state.organizer_busy.load(Ordering::SeqCst));
        assert!(claim_organizer(&state).is_ok());
    }

    #[test]
    fn merge_plan_refuses_legacy_library() {
        let base = tempfile::tempdir().unwrap();
        let cfg = base.path().join("cfg");
        let lib = base.path().join("lib");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(lib.join("Loose_v1")).unwrap(); // content, so not set up as organized
        fs::write(lib.join("Loose_v1").join("Loose.exe"), b"x").unwrap();
        let state = state_with(&cfg, &lib);
        assert_eq!(
            do_merge_plan(
                &state,
                base.path().to_str().unwrap(),
                &MergeOverrides::default()
            )
            .unwrap_err(),
            tr("org.merge_needs_organized", &[])
        );
    }

    #[test]
    fn plan_uitvoeren_en_ongedaan_maken_op_nep_bibliotheek() {
        let base = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let source = base.path().join("bron");
        let target = base.path().join("doel");
        fs::create_dir_all(&source).unwrap();
        make_messy_library(&source);
        let before = tree(&source);
        let state = state_with(cfg.path(), &source);

        // First scan so the library knows games.
        state
            .library
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .rescan()
            .unwrap();

        // Stale/unknown plan is refused.
        assert_eq!(do_check(&state, "nope").unwrap_err(), stale_plan());

        let plan = do_plan(&state, target.to_str().unwrap(), &PlanOverrides::default()).unwrap();
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert!(!plan.moves.is_empty());
        assert!(do_check(&state, &plan.id).unwrap().is_empty());
        assert_eq!(do_check(&state, "ander").unwrap_err(), stale_plan());

        let mut ticks = 0;
        let report = do_execute(&state, &plan.id, &mut |_| ticks += 1).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(ticks > 0);
        assert!(state.plan.lock().unwrap().is_none());
        let s = settings::load(cfg.path());
        assert_eq!(s.library_path.as_deref(), Some(target.as_path()));
        assert_eq!(s.organizer_target.as_deref(), Some(target.as_path()));
        {
            let g = state.library.lock().unwrap();
            let lib = g.as_ref().unwrap();
            assert_eq!(lib.root(), target.as_path());
            assert_eq!(lib.layout(), Layout::Organized);
            assert!(!lib.games().unwrap().is_empty());
        }

        // An organized library must not be planned again.
        assert_eq!(
            do_plan(
                &state,
                base.path().join("x").to_str().unwrap(),
                &PlanOverrides::default()
            )
            .unwrap_err(),
            "De huidige bibliotheek is al georganiseerd"
        );

        let runs = do_runs(&state).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, report.run_id);
        assert!(!runs[0].corrupt);

        let undo = do_undo(&state, &report.run_id, &mut |_| {}).unwrap();
        assert!(undo.failed.is_empty(), "{:?}", undo.failed);
        let s = settings::load(cfg.path());
        assert_eq!(s.library_path.as_deref(), Some(source.as_path()));
        {
            let g = state.library.lock().unwrap();
            let lib = g.as_ref().unwrap();
            assert_eq!(lib.root(), source.as_path());
            assert_eq!(lib.layout(), Layout::Legacy);
        }
        assert_eq!(tree(&source), before);
        assert_eq!(
            do_runs(&state).unwrap()[0].status,
            journal::RunStatus::Undone
        );
    }

    #[test]
    fn afrondfout_behoudt_rapport_als_waarschuwing() {
        let r = ExecReport {
            run_id: "a".into(),
            done: 3,
            failed: vec![],
            warnings: vec![],
        };
        let out = with_finish_result(r.clone(), Err("heropenen mislukt".into()));
        assert_eq!(out.done, 3);
        assert_eq!(out.warnings, vec!["heropenen mislukt".to_string()]);
        assert!(with_finish_result(r, Ok(())).warnings.is_empty());
    }

    #[test]
    fn verouderd_plan_na_bibliotheekwissel_verplaatst_niets() {
        let base = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let source = base.path().join("bron");
        let other = base.path().join("andere");
        let target = base.path().join("doel");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&other).unwrap();
        make_messy_library(&source);
        let before = tree(&source);
        let state = state_with(cfg.path(), &source);
        let plan = do_plan(&state, target.to_str().unwrap(), &PlanOverrides::default()).unwrap();
        // Library switches without the proposal being cleared.
        *state.library.lock().unwrap() = Some(open_library(&other).unwrap());
        assert_eq!(
            do_execute(&state, &plan.id, &mut |_| {}).unwrap_err(),
            stale_plan()
        );
        assert_eq!(tree(&source), before);
        assert!(!target.exists());
        assert_eq!(settings::load(cfg.path()).organizer_target, None);
    }

    #[test]
    fn vroege_fout_laat_organizer_target_ongemoeid() {
        let base = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let source = base.path().join("bron");
        let target = base.path().join("doel");
        fs::create_dir_all(&source).unwrap();
        make_messy_library(&source);
        let state = state_with(cfg.path(), &source);
        let old = base.path().join("oud");
        persist_target(&state, &old).unwrap();
        let plan = do_plan(&state, target.to_str().unwrap(), &PlanOverrides::default()).unwrap();
        // The target exists in the meantime as a file: executing fails early.
        fs::write(&target, "x").unwrap();
        assert!(do_execute(&state, &plan.id, &mut |_| {}).is_err());
        assert_eq!(
            settings::load(cfg.path()).organizer_target.as_deref(),
            Some(old.as_path())
        );
    }

    #[test]
    fn read_only_bibliotheek_weigert_organizer() {
        let base = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let source = base.path().join("bron");
        fs::create_dir_all(source.join(".launcher")).unwrap();
        fs::write(source.join(".launcher").join("lock"), "ANDERE-PC").unwrap();
        let state = state_with(cfg.path(), &source);
        let err = do_plan(
            &state,
            base.path().join("doel").to_str().unwrap(),
            &PlanOverrides::default(),
        )
        .unwrap_err();
        assert_eq!(err, read_only_msg());
        assert_eq!(
            do_undo(&state, "abc", &mut |_| {}).unwrap_err(),
            "Er is nog geen organizer-run uitgevoerd"
        );
    }

    #[test]
    fn execute_refused_while_importing() {
        let base = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let source = base.path().join("bron");
        fs::create_dir_all(&source).unwrap();
        let state = state_with(cfg.path(), &source);
        state.import.busy.store(true, Ordering::SeqCst);
        let err = do_execute(&state, "x", &mut |_| {}).unwrap_err();
        assert!(err.contains("import"), "{err}");
        // The flag does not stay stuck and the library stays open.
        assert!(!state.organizer_busy.load(Ordering::SeqCst));
        assert!(state.library.lock().unwrap().is_some());
        // Without import activity the call proceeds (here: unknown proposal).
        state.import.busy.store(false, Ordering::SeqCst);
        let err = do_execute(&state, "x", &mut |_| {}).unwrap_err();
        assert!(!err.contains("import"), "{err}");
        assert!(!state.organizer_busy.load(Ordering::SeqCst));
    }

    #[test]
    fn runs_zonder_target_is_leeg() {
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(cfg.path().to_path_buf(), None, None);
        assert!(do_runs(&state).unwrap().is_empty());
    }

    #[test]
    fn plan_weigert_relatief_pad_en_schijfwortel() {
        let base = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let source = base.path().join("bron");
        fs::create_dir_all(&source).unwrap();
        let state = state_with(cfg.path(), &source);
        for bad in ["doel", r"..\doel", r"\doel"] {
            let err = do_plan(&state, bad, &PlanOverrides::default()).unwrap_err();
            assert!(err.contains("volledig pad"), "{bad}: {err}");
        }
        for root in ["D:\\", "C:/"] {
            let err = do_plan(&state, root, &PlanOverrides::default()).unwrap_err();
            assert!(err.contains("hoofdmap van de schijf"), "{root}: {err}");
        }
    }
}
