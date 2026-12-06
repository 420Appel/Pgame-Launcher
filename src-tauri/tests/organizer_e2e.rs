//! End-to-end: messy library -> plan -> execute -> rescan -> undo.
//! Only tempdirs; never touches real user data.
#![cfg(feature = "fixtures")]

use std::fs;
use std::path::Path;

use pgame_launcher_lib::fixtures::make_messy_library;
use pgame_launcher_lib::journal::journal_dir;
use pgame_launcher_lib::library::Library;
use pgame_launcher_lib::model::{LaunchTarget, ScanMode};
use pgame_launcher_lib::organizer::exec::{execute, undo};
use pgame_launcher_lib::organizer::plan::{PlanOverrides, plan_reorganization};

const HOST: &str = "e2e-host";

/// All paths (relative) with file contents; `.launcher` is skipped.
fn snapshot(dir: &Path) -> Vec<(String, String)> {
    fn go(base: &Path, d: &Path, out: &mut Vec<(String, String)>) {
        for e in fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if rel == ".launcher" {
                continue;
            }
            if p.is_dir() {
                out.push((rel, "<dir>".into()));
                go(base, &p, out);
            } else {
                out.push((rel, fs::read_to_string(&p).unwrap_or_default()));
            }
        }
    }
    let mut v = Vec::new();
    go(dir, dir, &mut v);
    v.sort();
    v
}

#[test]
fn organize_rescan_and_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let bron = tmp.path().join("bron");
    let doel = tmp.path().join("doel");
    make_messy_library(&bron);

    let prior = {
        let mut lib = Library::open(&bron, HOST).unwrap();
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        let v2 = games
            .iter()
            .flat_map(|g| g.versions.iter())
            .find(|v| v.path.ends_with("Summertime V2"))
            .expect("Summertime V2 gevonden")
            .clone();
        let exe = v2.path.join("Summertime.exe");
        lib.set_launch_override(v2.id, LaunchTarget::Exe(exe))
            .unwrap();
        lib.mark_played(v2.id, 500).unwrap();
        lib.prior_index().unwrap()
    };

    let plan = plan_reorganization(
        &bron,
        &doel,
        &prior,
        &PlanOverrides::default(),
        HOST,
        "2026-11-30",
        1000,
    );
    assert!(plan.problems.is_empty(), "problemen: {:?}", plan.problems);

    let before = snapshot(&bron);
    let report = execute(&plan, "run-e2e", 1000, &mut |_| {}).unwrap();
    assert!(report.failed.is_empty(), "mislukt: {:?}", report.failed);

    {
        let mut lib = Library::open(&doel, HOST).unwrap();
        lib.rescan_with(ScanMode::Full).unwrap();
        let games = lib.games().unwrap();
        let versions: usize = games.iter().map(|g| g.versions.len()).sum();
        assert_eq!(
            games.len(),
            9,
            "games: {:?}",
            games.iter().map(|g| &g.title).collect::<Vec<_>>()
        );
        assert_eq!(versions, 10);
        let summer = games
            .iter()
            .find(|g| g.title == "Summertime")
            .expect("Summertime");
        assert_eq!(summer.versions.len(), 2);
        let v2 = summer
            .versions
            .iter()
            .find(|v| v.version.as_deref() == Some("2"))
            .expect("versie 2");
        assert!(v2.user_override);
        assert_eq!(v2.last_played, Some(500));
        let expected_dir = doel.join("common").join("Summertime").join("2");
        match v2.target.as_ref().expect("target") {
            LaunchTarget::Exe(p) | LaunchTarget::Html(p) => {
                assert!(
                    p.starts_with(&expected_dir),
                    "{p:?} niet onder {expected_dir:?}"
                );
            }
        }
    }

    let jpath = journal_dir(&doel).join("run-e2e.jsonl");
    undo(&jpath, 2000, &mut |_| {}).unwrap();
    assert_eq!(
        snapshot(&bron),
        before,
        "bron na undo gelijk aan voor execute"
    );
}
