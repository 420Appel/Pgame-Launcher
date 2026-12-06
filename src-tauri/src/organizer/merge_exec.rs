//! Executing a merge proposal ("Map toevoegen"): moving version folders (same
//! drive) or copying (other drive, originals stay in place), and creating or extending `game.json`.
//! Reuses the organizer journal: every step is recorded beforehand as an intent in the
//! journal, so resume, undo and the list of earlier runs just work along.
//!
//! Per item, directly after the move/copy comes the `WriteManifest`, so that an interrupted run
//! leaves only complete games behind (the revised proposal then sees those as "already present").

use crate::fsops::is_within;
use crate::i18n::tr;
use crate::import::matching::content_signature;
use crate::journal::Action;
use crate::manifest::{
    GameManifest, MANIFEST_FILE, MANIFEST_SCHEMA, ManifestVersion, new_game_id, read_manifest,
    to_json,
};
use crate::organizer::exec::{self, ExecError, ExecReport, FailedAction, Progress};
use crate::organizer::merge::{MergeItem, MergeKind, MergePlan};
use crate::organizer::plan::ReorgPlan;
use std::path::{Path, PathBuf};

struct Game {
    dir: PathBuf,
    manifest: GameManifest,
}

fn new_manifest(title: &str, now: i64) -> GameManifest {
    GameManifest {
        schema: MANIFEST_SCHEMA,
        id: new_game_id(),
        title: title.to_string(),
        versions: Vec::new(),
        default_version: None,
        save_dir_override: None,
        sources: Vec::new(),
        tags: Vec::new(),
        description: None,
        developer: None,
        last_played: None,
        playtime_secs: 0,
        added_at: now,
        recent_sessions: Vec::new(),
        user_edited: Vec::new(),
        media: None,
        meta_status: None,
        latest_version: None,
        play_with: None,
        hints: None,
        alt_titles: Vec::new(),
        publisher: None,
        released: None,
        rating: None,
        age_rating: None,
        external_ids: Default::default(),
        field_sources: Default::default(),
        tag_sources: Default::default(),
        extra: Default::default(),
    }
}

fn included(item: &MergeItem) -> bool {
    item.include
        && item.target.is_some()
        && matches!(item.kind, MergeKind::NewGame | MergeKind::NewVersion { .. })
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(crate::fsops::extended(p)).is_ok()
}

/// Turns the proposal into journal actions: per item `MkDir` (new game, once), `Move`
/// (for copying the same action, read as a copy by the executor) and `WriteManifest`.
pub fn merge_reorg_plan(plan: &MergePlan, now: i64, with_sizes: bool) -> Result<ReorgPlan, String> {
    let lib = &plan.target;
    let common = lib.join("common");
    let mut actions: Vec<Action> = Vec::new();
    let mut games: Vec<Game> = Vec::new();
    for item in plan.items.iter().filter(|i| included(i)) {
        let target = item.target.as_ref().expect("included heeft een doel");
        let invalid = || {
            tr(
                "exec.merge_invalid_target",
                &[("path", &target.display().to_string())],
            )
        };
        let game_dir = target.parent().ok_or_else(invalid)?;
        if game_dir.parent() != Some(common.as_path())
            || !is_within(target, game_dir)
            || target.file_name().is_none()
        {
            return Err(invalid());
        }
        let version_folder = target
            .file_name()
            .expect("gecontroleerd")
            .to_string_lossy()
            .into_owned();
        let idx = match games.iter().position(|g| g.dir == game_dir) {
            Some(i) => i,
            None => {
                let manifest = if item.kind == MergeKind::NewGame {
                    if exists(game_dir) {
                        return Err(tr(
                            "exec.merge_game_folder_exists",
                            &[("path", &game_dir.display().to_string())],
                        ));
                    }
                    actions.push(Action::MkDir {
                        path: game_dir.to_path_buf(),
                    });
                    new_manifest(&item.title, now)
                } else {
                    match read_manifest(game_dir) {
                        Ok(Some(m)) => m,
                        _ => {
                            return Err(tr(
                                "exec.merge_no_manifest",
                                &[("path", &game_dir.join(MANIFEST_FILE).display().to_string())],
                            ));
                        }
                    }
                };
                games.push(Game {
                    dir: game_dir.to_path_buf(),
                    manifest,
                });
                games.len() - 1
            }
        };
        actions.push(Action::Move {
            from: item.source.clone(),
            to: target.clone(),
        });
        let (files, size) = if with_sizes {
            let (f, s) = content_signature(&item.source);
            (Some(f), Some(s))
        } else {
            (None, None)
        };
        let m = &mut games[idx].manifest;
        if m.versions.iter().any(|v| v.folder == version_folder) {
            return Err(invalid());
        }
        m.versions.push(ManifestVersion {
            folder: version_folder,
            version: item.version.clone(),
            label: item.label.clone(),
            engine: item.engine,
            launch: None,
            user_override: false,
            added_at: now,
            size_bytes: size,
            last_played: None,
            original_name: Some(item.original_name.clone()),
            source_archive: None,
            file_count: files,
            playtime_secs: 0,
            extra: Default::default(),
        });
        for s in &mut m.sources {
            s.baseline_version = s.version.clone();
        }
        actions.push(Action::WriteManifest {
            path: game_dir.join(MANIFEST_FILE),
            json: to_json(m),
        });
    }
    if actions.is_empty() {
        return Err(tr("exec.merge_nothing", &[]));
    }
    Ok(ReorgPlan {
        id: plan.id.clone(),
        // Journal and "undo" operate on the library itself.
        source: lib.clone(),
        target: lib.clone(),
        moves: Vec::new(),
        non_games: Vec::new(),
        problems: Vec::new(),
        actions,
        archive_links: Vec::new(),
    })
}

fn failure(error: String) -> FailedAction {
    FailedAction {
        description: tr("exec.merge_check", &[]),
        error,
        from: None,
        to: None,
    }
}

/// Read-only dry run: blocks of the proposal and everything that would fail on execution.
pub fn merge_check(plan: &MergePlan, now: i64) -> Vec<FailedAction> {
    if plan.blocked() {
        return plan
            .problems
            .iter()
            .map(|p| failure(format!("{p:?}")))
            .collect();
    }
    match merge_reorg_plan(plan, now, false) {
        Ok(r) => exec::dry_run_merge(&r, plan.copy),
        Err(e) => vec![failure(e)],
    }
}

/// Executes the proposal with a journal. The caller checks the dry run beforehand.
pub fn merge_run(
    plan: &MergePlan,
    run_id: &str,
    now: i64,
    ctl: exec::RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    if plan.blocked() {
        return Err(ExecError::Blocked(plan.problems.clone()));
    }
    let reorg = merge_reorg_plan(plan, now, true).map_err(|e| {
        ExecError::Journal(std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    })?;
    exec::execute_merge(&reorg, plan.copy, run_id, now, ctl, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::matching::load_existing;
    use crate::journal::{journal_dir, list_runs};
    use crate::organizer::exec::CrashPoint;
    use crate::organizer::merge::{MergeOverrides, plan_merge_with};
    use crate::organizer::plan::PlanProblem;
    use crate::test_support::make_tree;
    use std::fs;
    use tempfile::tempdir;

    const R1: &str = "20261203-100000-aaaa";
    const R2: &str = "20261203-110000-bbbb";

    fn plan_raw(src: &Path, lib: &Path, copy: bool) -> MergePlan {
        let (existing, _) = load_existing(&lib.join("common")).unwrap();
        plan_merge_with(src, lib, &existing, &MergeOverrides::default(), &|_, _| {
            Ok(!copy)
        })
    }

    fn plan(src: &Path, lib: &Path, copy: bool) -> MergePlan {
        let p = plan_raw(src, lib, copy);
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        p
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        fs::create_dir_all(lib.join("common")).unwrap();
        (t, lib, src)
    }

    fn run(plan: &MergePlan, id: &str) -> ExecReport {
        merge_run(plan, id, 100, exec::RunCtl::default(), &mut |_| {}).unwrap()
    }

    fn manifest(lib: &Path, game: &str) -> GameManifest {
        read_manifest(&lib.join("common").join(game))
            .unwrap()
            .expect("game.json")
    }

    fn jpath(lib: &Path, id: &str) -> PathBuf {
        journal_dir(lib).join(format!("{id}.jsonl"))
    }

    fn junction(link: &Path, target: &Path) {
        let st = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(st.status.success(), "mklink mislukt");
    }

    #[test]
    fn execute_moves_and_writes_manifests() {
        let (_t, lib, src) = setup();
        make_tree(
            &src,
            &[
                "Alpha v1.0/Alpha.exe",
                "Alpha v2.0/Alpha.exe",
                "Beta v0.5/Beta.exe",
            ],
        );
        let p = plan(&src, &lib, false);
        assert!(merge_check(&p, 100).is_empty());
        let rep = run(&p, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(!src.join("Alpha v1.0").exists() && !src.join("Beta v0.5").exists());
        let a = manifest(&lib, "Alpha");
        assert_eq!(a.versions.len(), 2);
        assert_eq!(a.title, "Alpha");
        let folders: Vec<_> = a.versions.iter().map(|v| v.folder.as_str()).collect();
        assert!(
            folders.contains(&"1.0") && folders.contains(&"2.0"),
            "{folders:?}"
        );
        assert_eq!(a.versions[0].file_count, Some(1));
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
        assert_eq!(manifest(&lib, "Beta").versions.len(), 1);
        let runs = list_runs(&journal_dir(&lib)).unwrap();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].ended);
        assert_eq!(runs[0].source, lib);
    }

    #[test]
    fn execute_copy_mode_leaves_originals() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Alpha v1.0/data/a.bin"]);
        let p = plan(&src, &lib, true);
        assert!(p.copy);
        let rep = run(&p, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(src.join("Alpha v1.0/Alpha.exe").is_file());
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
        assert!(lib.join("common/Alpha/1.0/data/a.bin").is_file());
        let leftovers: Vec<_> = fs::read_dir(lib.join("common/Alpha"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.iter().all(|n| !n.ends_with(".pgl-copy")),
            "{leftovers:?}"
        );
        // Undo only deletes our own copies; the originals stay.
        let u = exec::undo(&jpath(&lib, R1), 200, &mut |_| {}).unwrap();
        assert!(u.failed.is_empty(), "{:?}", u.failed);
        assert!(src.join("Alpha v1.0/Alpha.exe").is_file());
        assert!(!lib.join("common/Alpha").exists());
    }

    #[test]
    fn copy_undo_keeps_changed_copy() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        run(&plan(&src, &lib, true), R1);
        fs::write(lib.join("common/Alpha/1.0/save.dat"), "x").unwrap();
        let u = exec::undo(&jpath(&lib, R1), 200, &mut |_| {}).unwrap();
        assert!(!u.failed.is_empty());
        assert!(lib.join("common/Alpha/1.0/save.dat").is_file());
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
    }

    #[test]
    fn undo_restores_existing_game_manifest() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        run(&plan(&src, &lib, false), R1);
        let src2 = _t.path().join("src2");
        make_tree(&src2, &["Alpha v2.0/Alpha.exe"]);
        let before = fs::read_to_string(lib.join("common/Alpha/game.json")).unwrap();
        let p = plan(&src2, &lib, false);
        assert!(matches!(p.items[0].kind, MergeKind::NewVersion { .. }));
        let rep = run(&p, R2);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert_eq!(manifest(&lib, "Alpha").versions.len(), 2);
        assert!(lib.join("common/Alpha/2.0/Alpha.exe").is_file());
        let u = exec::undo(&jpath(&lib, R2), 300, &mut |_| {}).unwrap();
        assert!(u.failed.is_empty(), "{:?}", u.failed);
        assert!(src2.join("Alpha v2.0/Alpha.exe").is_file());
        assert!(!lib.join("common/Alpha/2.0").exists());
        assert_eq!(
            fs::read_to_string(lib.join("common/Alpha/game.json")).unwrap(),
            before
        );
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
    }

    #[test]
    fn rerun_after_interrupt_copies_only_rest() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Beta v0.5/Beta.exe"]);
        let p = plan(&src, &lib, true);
        let reorg = merge_reorg_plan(&p, 100, true).unwrap();
        // [MkDir A, Move A, Manifest A, MkDir B, Move B, Manifest B]: interrupt before Beta.
        assert_eq!(reorg.actions.len(), 6);
        exec::execute_merge_crashing(&reorg, true, R1, 3, CrashPoint::AfterIntent).unwrap();
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
        assert!(!lib.join("common/Beta").exists());
        // As long as the run is not finished, no new proposal comes.
        let blocked = plan_raw(&src, &lib, true);
        assert!(
            blocked.problems.contains(&PlanProblem::UnfinishedRun),
            "{:?}",
            blocked.problems
        );
        assert!(!merge_check(&blocked, 100).is_empty());
        // Resuming copies only the rest (no duplicate Alpha).
        let rep = exec::resume(&jpath(&lib, R1), 200, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(lib.join("common/Beta/0.5/Beta.exe").is_file());
        assert_eq!(manifest(&lib, "Alpha").versions.len(), 1);
        assert_eq!(manifest(&lib, "Beta").versions.len(), 1);
        assert!(src.join("Alpha v1.0/Alpha.exe").is_file());
        // Now everything is "already present".
        let p2 = plan(&src, &lib, true);
        assert!(
            p2.items
                .iter()
                .all(|i| matches!(i.kind, MergeKind::AlreadyPresent { .. })),
            "{:?}",
            p2.items
        );
        assert!(!lib.join("common").join("Alpha (2)").exists());
    }

    #[test]
    fn mid_copy_crash_blocks_new_plans_resumes_and_undoes_cleanly() {
        for undo in [false, true] {
            let (_t, lib, src) = setup();
            make_tree(&src, &["Alpha v1.0/Alpha.exe", "Beta v0.5/Beta.exe"]);
            let p = plan(&src, &lib, true);
            let reorg = merge_reorg_plan(&p, 100, true).unwrap();
            // Interrupt after the MkDir of Beta, in the middle of the copy (intent is already in the journal).
            exec::execute_merge_crashing(&reorg, true, R1, 4, CrashPoint::AfterIntent).unwrap();
            let staging = lib.join("common/Beta/.0.5.pgl-copy");
            fs::create_dir_all(&staging).unwrap();
            fs::write(staging.join("partial.bin"), "half").unwrap();
            assert!(lib.join("common/Beta").is_dir());
            let blocked = plan_raw(&src, &lib, true);
            assert!(blocked.problems.contains(&PlanProblem::UnfinishedRun));
            if undo {
                let u = exec::undo(&jpath(&lib, R1), 300, &mut |_| {}).unwrap();
                assert!(u.failed.is_empty(), "{:?}", u.failed);
                assert!(!lib.join("common/Beta").exists());
                assert!(!lib.join("common/Alpha").exists());
                assert!(src.join("Beta v0.5/Beta.exe").is_file());
                // Every undone step is in the journal with an UndoIntent/Undone.
                let run = crate::journal::load_run(&jpath(&lib, R1)).unwrap();
                assert!(run.undo_ended);
                assert!(
                    run.entries
                        .iter()
                        .all(|e| e.state == crate::journal::EntryState::Undone),
                    "{:?}",
                    run.entries
                );
                // Cleaned up: a new proposal is possible again.
                assert!(plan_raw(&src, &lib, true).problems.is_empty());
            } else {
                let rep = exec::resume(&jpath(&lib, R1), 200, &mut |_| {}).unwrap();
                assert!(rep.failed.is_empty(), "{:?}", rep.failed);
                assert!(lib.join("common/Beta/0.5/Beta.exe").is_file());
                assert!(!lib.join("common/Beta/0.5/partial.bin").exists());
                assert!(!staging.exists());
                assert_eq!(manifest(&lib, "Beta").versions.len(), 1);
                assert_eq!(manifest(&lib, "Alpha").versions.len(), 1);
                assert!(plan_raw(&src, &lib, true).problems.is_empty());
            }
        }
    }

    #[test]
    fn leftover_staging_without_manifest_blocks_plans() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        fs::create_dir_all(lib.join("common/Zed/.1.0.pgl-copy")).unwrap();
        assert!(
            plan_raw(&src, &lib, true)
                .problems
                .contains(&PlanProblem::UnfinishedRun)
        );
    }

    #[test]
    fn move_mode_refuses_junction_anywhere_inside_the_tree() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Alpha v1.0/data/x.bin"]);
        let outside = _t.path().join("outside");
        make_tree(&outside, &["secret.txt"]);
        let p = plan(&src, &lib, false);
        junction(&src.join("Alpha v1.0/data/link"), &outside);
        let rep = run(&p, R1);
        assert!(!rep.failed.is_empty());
        assert!(src.join("Alpha v1.0/Alpha.exe").is_file());
        assert!(!lib.join("common/Alpha/1.0").exists());
        assert!(outside.join("secret.txt").is_file());
    }

    #[test]
    fn run_without_mode_can_be_abandoned_without_touching_files() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Beta v0.5/Beta.exe"]);
        let p = plan(&src, &lib, true);
        let reorg = merge_reorg_plan(&p, 100, true).unwrap();
        exec::execute_merge_crashing(&reorg, true, R1, 3, CrashPoint::AfterIntent).unwrap();
        // A healthy run may not be closed: resume or undo.
        assert!(exec::abandon(&jpath(&lib, R1), 5).is_err());
        fs::remove_file(journal_dir(&lib).join(format!("{R1}.merge.json"))).unwrap();
        assert!(
            plan_raw(&src, &lib, true)
                .problems
                .contains(&PlanProblem::UnfinishedRun)
        );
        let before = fs::read_to_string(lib.join("common/Alpha/game.json")).unwrap();
        exec::abandon(&jpath(&lib, R1), 5).unwrap();
        // Only a journal line: no file changed.
        assert_eq!(
            fs::read_to_string(lib.join("common/Alpha/game.json")).unwrap(),
            before
        );
        assert!(src.join("Beta v0.5/Beta.exe").is_file());
        let run = crate::journal::load_run(&jpath(&lib, R1)).unwrap();
        assert_eq!(run.status(), crate::journal::RunStatus::Abandoned);
        // It no longer blocks new proposals (the empty game folder Beta has no staging).
        assert!(
            !plan_raw(&src, &lib, true)
                .problems
                .contains(&PlanProblem::UnfinishedRun)
        );
        // Resume and undo stay closed.
        assert!(exec::resume(&jpath(&lib, R1), 6, &mut |_| {}).is_err());
        assert!(exec::undo(&jpath(&lib, R1), 6, &mut |_| {}).is_err());
        assert!(exec::abandon(&jpath(&lib, R1), 7).is_err());
    }

    #[test]
    fn resume_and_undo_refuse_a_run_without_its_mode() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Beta v0.5/Beta.exe"]);
        let p = plan(&src, &lib, true);
        let reorg = merge_reorg_plan(&p, 100, true).unwrap();
        exec::execute_merge_crashing(&reorg, true, R1, 3, CrashPoint::AfterIntent).unwrap();
        let marker = journal_dir(&lib).join(format!("{R1}.merge.json"));
        assert!(marker.is_file());
        fs::write(&marker, "garbage").unwrap();
        assert!(exec::resume(&jpath(&lib, R1), 200, &mut |_| {}).is_err());
        assert!(exec::undo(&jpath(&lib, R1), 200, &mut |_| {}).is_err());
        fs::remove_file(&marker).unwrap();
        assert!(exec::resume(&jpath(&lib, R1), 200, &mut |_| {}).is_err());
        assert!(exec::undo(&jpath(&lib, R1), 200, &mut |_| {}).is_err());
        // Never treat a copy as a move: everything is still there.
        assert!(src.join("Beta v0.5/Beta.exe").is_file());
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
    }

    #[test]
    fn copy_undo_compares_modification_time() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        run(&plan(&src, &lib, true), R1);
        let f = lib.join("common/Alpha/1.0/Alpha.exe");
        let t = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(t)
            .unwrap();
        let u = exec::undo(&jpath(&lib, R1), 200, &mut |_| {}).unwrap();
        assert!(!u.failed.is_empty());
        assert!(f.is_file());
    }

    #[test]
    fn manifest_is_reread_so_concurrent_changes_survive_run_and_undo() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        run(&plan(&src, &lib, false), R1);
        let src2 = _t.path().join("src2");
        make_tree(&src2, &["Alpha v2.0/Alpha.exe"]);
        let p = plan(&src2, &lib, false);
        let reorg = merge_reorg_plan(&p, 100, true).unwrap();
        // [Move, WriteManifest]: interrupt between those two, while the game writes play time.
        exec::execute_merge_crashing(&reorg, false, R2, 0, CrashPoint::AfterAction).unwrap();
        let dir = lib.join("common/Alpha");
        let mut m = read_manifest(&dir).unwrap().unwrap();
        m.playtime_secs = 99;
        crate::fsops::write_atomic(&dir.join("game.json"), &to_json(&m)).unwrap();
        let rep = exec::resume(&jpath(&lib, R2), 200, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let after = manifest(&lib, "Alpha");
        assert_eq!(after.playtime_secs, 99);
        assert_eq!(after.versions.len(), 2);
        // Undo removes only our version.
        let u = exec::undo(&jpath(&lib, R2), 300, &mut |_| {}).unwrap();
        assert!(u.failed.is_empty(), "{:?}", u.failed);
        let back = manifest(&lib, "Alpha");
        assert_eq!(back.playtime_secs, 99);
        assert_eq!(back.versions.len(), 1);
    }

    #[test]
    fn cancel_stops_after_an_item_and_resume_finishes() {
        use std::sync::Mutex;
        use std::sync::atomic::AtomicBool;
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Beta v0.5/Beta.exe"]);
        let p = plan(&src, &lib, true);
        let cancel = AtomicBool::new(true);
        let lock = Mutex::new(());
        let ctl = exec::RunCtl {
            edit_lock: Some(&lock),
            cancel: Some(&cancel),
        };
        let mut seen: Vec<String> = Vec::new();
        let rep = merge_run(&p, R1, 100, ctl, &mut |pr| seen.push(pr.current)).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(!rep.warnings.is_empty());
        assert!(lib.join("common/Alpha/1.0/Alpha.exe").is_file());
        assert!(!lib.join("common/Beta").exists());
        // Progress within a copy names the folder being copied.
        assert!(seen.iter().any(|c| c.contains("Alpha v1.0")), "{seen:?}");
        let runs = list_runs(&journal_dir(&lib)).unwrap();
        assert!(!runs[0].ended);
        let rep = exec::resume(&jpath(&lib, R1), 200, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(lib.join("common/Beta/0.5/Beta.exe").is_file());
    }

    #[test]
    fn classify_dropped_uses_game_root_detection() {
        use crate::organizer::merge::{DropKind, classify_dropped};
        let t = tempdir().unwrap();
        let games = t.path().join("games");
        make_tree(
            &games,
            &["Alpha v1.0/Alpha.exe", "Alpha v1.0/extra/setup.zip"],
        );
        let archives = t.path().join("archives");
        make_tree(&archives, &["x.zip"]);
        let zip = archives.join("x.zip");
        assert_eq!(
            classify_dropped(std::slice::from_ref(&games)).kind,
            DropKind::UnpackedGames
        );
        assert_eq!(
            classify_dropped(std::slice::from_ref(&archives)).kind,
            DropKind::Archives
        );
        assert_eq!(
            classify_dropped(std::slice::from_ref(&zip)).kind,
            DropKind::Archives
        );
        assert_eq!(classify_dropped(&[games, zip]).kind, DropKind::Mixed);
    }

    #[test]
    fn never_overwrites_existing_version_folder() {
        for copy in [false, true] {
            let (_t, lib, src) = setup();
            make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
            run(&plan(&src, &lib, false), R1);
            let src2 = _t.path().join("src2");
            make_tree(&src2, &["Alpha v2.0/Alpha.exe"]);
            let p = plan(&src2, &lib, copy);
            // After the proposal something shows up at the target place anyway.
            let target = p.items[0].target.clone().unwrap();
            fs::create_dir_all(&target).unwrap();
            fs::write(target.join("mine.txt"), "keep").unwrap();
            let before = fs::read_to_string(lib.join("common/Alpha/game.json")).unwrap();
            assert!(!merge_check(&p, 100).is_empty());
            let rep = run(&p, R2);
            assert!(!rep.failed.is_empty(), "copy={copy}");
            assert_eq!(fs::read_to_string(target.join("mine.txt")).unwrap(), "keep");
            assert!(!target.join("Alpha.exe").exists());
            assert!(src2.join("Alpha v2.0/Alpha.exe").is_file());
            // No version in game.json that is not there.
            assert_eq!(
                fs::read_to_string(lib.join("common/Alpha/game.json")).unwrap(),
                before
            );
        }
    }

    #[test]
    fn dry_run_reports_problems_without_writing() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        let p = plan(&src, &lib, false);
        assert!(merge_check(&p, 100).is_empty());
        fs::remove_dir_all(src.join("Alpha v1.0")).unwrap();
        let f = merge_check(&p, 100);
        assert!(!f.is_empty());
        assert!(!lib.join(".launcher").exists());
        assert!(!lib.join("common/Alpha").exists());
        // A blocked proposal is not executed.
        let mut blocked = p.clone();
        blocked
            .problems
            .push(crate::organizer::plan::PlanProblem::SameFolder);
        assert!(!merge_check(&blocked, 100).is_empty());
        assert!(matches!(
            merge_run(&blocked, R1, 100, exec::RunCtl::default(), &mut |_| {}),
            Err(ExecError::Blocked(_))
        ));
        assert!(!lib.join(".launcher").exists());
    }

    #[test]
    fn copy_never_follows_junction_inside_source() {
        let (_t, lib, src) = setup();
        make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
        let outside = _t.path().join("outside");
        make_tree(&outside, &["secret.txt"]);
        let p = plan(&src, &lib, true);
        junction(&src.join("Alpha v1.0/link"), &outside);
        let rep = run(&p, R1);
        assert!(!rep.failed.is_empty());
        assert!(!lib.join("common/Alpha/1.0").exists());
        assert!(!lib.join("common/Alpha/.1.0.pgl-copy").exists());
        assert!(outside.join("secret.txt").is_file());
    }

    #[test]
    fn source_that_became_a_junction_is_refused() {
        for copy in [false, true] {
            let (_t, lib, src) = setup();
            make_tree(&src, &["Alpha v1.0/Alpha.exe"]);
            let p = plan(&src, &lib, copy);
            let elsewhere = _t.path().join("elsewhere");
            fs::create_dir_all(&elsewhere).unwrap();
            fs::rename(src.join("Alpha v1.0"), elsewhere.join("Alpha v1.0")).unwrap();
            junction(&src.join("Alpha v1.0"), &elsewhere.join("Alpha v1.0"));
            let f = merge_check(&p, 100);
            assert!(!f.is_empty(), "copy={copy}");
            let rep = run(&p, R1);
            assert!(!rep.failed.is_empty(), "copy={copy}");
            assert!(!lib.join("common/Alpha/1.0").exists());
            assert!(elsewhere.join("Alpha v1.0/Alpha.exe").is_file());
        }
    }
}
