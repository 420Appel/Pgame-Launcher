//! End-to-end: inbox watcher -> queue -> prepare/place (fake extractor) -> rescan -> archive.
//! Only tempdirs and a fake extractor; never touches real user data.
#![cfg(feature = "fixtures")]

use std::cell::Cell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chrono::NaiveDate;
use pgame_launcher_lib::fixtures::{import_fake_archives, make_import_library};
use pgame_launcher_lib::import::archive_clean::{ArchiveLink, list_archive};
use pgame_launcher_lib::import::pipeline::{Env, PrepareOutcome, prepare};
use pgame_launcher_lib::import::place::place_job;
use pgame_launcher_lib::import::queue::{AttentionReason, JobState, Queue};
use pgame_launcher_lib::import::set_import_enabled;
use pgame_launcher_lib::import::watch::{FileProbe, InboxWatcher, RealProbe};
use pgame_launcher_lib::library::Library;

const HOST: &str = "e2e-host";
const TODAY: &str = "2026-12-01";

/// Probe with fixed files: stable and never locked.
struct StaticProbe {
    files: Vec<PathBuf>,
    stats: HashMap<PathBuf, (u64, i64)>,
}

impl FileProbe for StaticProbe {
    fn list(&self, _dir: &Path) -> io::Result<Vec<PathBuf>> {
        Ok(self.files.clone())
    }
    fn stat(&self, p: &Path) -> io::Result<(u64, i64)> {
        self.stats
            .get(p)
            .copied()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }
    fn exclusive_ok(&self, _p: &Path) -> bool {
        true
    }
}

fn probe_for(inbox: &Path) -> StaticProbe {
    let mut files = Vec::new();
    let mut stats = HashMap::new();
    for e in std::fs::read_dir(inbox).unwrap().flatten() {
        let p = inbox.join(e.file_name());
        stats.insert(p.clone(), RealProbe.stat(&p).unwrap());
        files.push(p);
    }
    files.sort();
    StaticProbe { files, stats }
}

#[test]
fn inbox_to_library_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let lib_root = tmp.path().join("lib");
    make_import_library(&lib_root);
    set_import_enabled(&lib_root, true).unwrap();

    let mut lib = Library::open(&lib_root, HOST).unwrap();
    lib.rescan().unwrap();

    // Two polls with a fake clock, 10 s apart: only at the second are the files stable.
    let inbox = lib_root.join("inbox");
    let probe = probe_for(&inbox);
    let mut queue = Queue::load(&lib_root).unwrap();
    let mut watcher = InboxWatcher::default();
    assert!(watcher.poll(&inbox, 100, &probe, &queue).is_empty());
    let groups = watcher.poll(&inbox, 110, &probe, &queue);
    assert_eq!(groups.len(), 3, "groepen: {groups:?}");
    for (i, parts) in groups.into_iter().enumerate() {
        queue.enqueue(parts, false, format!("20261201-120000-{i:04x}"), 110);
    }
    assert_eq!(queue.jobs.len(), 3);
    queue.save(&lib_root).unwrap();

    // Like the worker: prepare, then place (or put the attention on the job).
    let extractor = import_fake_archives();
    let cancel = AtomicBool::new(false);
    let free = |_: &Path| -> io::Result<u64> { Ok(1 << 40) };
    let env = Env {
        lib: &lib_root,
        extractor: &extractor,
        free_space: &free,
        cancel: &cancel,
        today: TODAY,
        now: 200,
        user_passwords: &[],
        move_dropped: false,
        same_volume: &|_: &Path, _: &Path| Ok(true),
    };
    let done = Cell::new(0);
    for job in &mut queue.jobs {
        match prepare(job, &env, None, &mut |_, _| {}) {
            PrepareOutcome::Ready(p) => {
                job.state = JobState::Placing;
                place_job(job, &p, &env);
                assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
                done.set(done.get() + 1);
            }
            PrepareOutcome::Attention(r) => {
                job.state = JobState::Attention;
                job.attention = Some(r);
            }
            PrepareOutcome::Cancelled => panic!("niet geannuleerd"),
        }
    }
    assert_eq!(
        done.get(),
        2,
        "{:?}",
        queue
            .jobs
            .iter()
            .map(|j| (&j.archive, j.state, &j.attention))
            .collect::<Vec<_>>()
    );
    queue.save(&lib_root).unwrap();

    // pdf-pages-to-jpg: attention, archive stays in the inbox.
    let pdf = queue
        .jobs
        .iter()
        .find(|j| j.archive.ends_with("pdf-pages-to-jpg.zip"))
        .expect("pdf-pages-to-jpg-job");
    assert_eq!(pdf.state, JobState::Attention);
    assert!(matches!(
        pdf.attention,
        Some(AttentionReason::NotAGame { .. })
    ));
    assert!(inbox.join("pdf-pages-to-jpg.zip").exists());

    // Rescan: both games have two versions with the expected default version.
    lib.rescan().unwrap();
    let games = lib.games().unwrap();
    let default_of = |title: &str| {
        let g = games
            .iter()
            .find(|g| g.title == title)
            .unwrap_or_else(|| panic!("{title} ontbreekt"));
        assert_eq!(g.versions.len(), 2, "{title}: {:?}", g.versions);
        g.versions
            .iter()
            .find(|v| v.id == g.default_version_id)
            .expect("standaardversie")
            .version
            .clone()
    };
    assert_eq!(default_of("Gladiator Who Fucks").as_deref(), Some("0.9"));
    assert_eq!(default_of("TameIt2").as_deref(), Some("0.13.0.239"));

    // Archive: two completely placed archives, 30 days retention.
    let today = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    let entries = list_archive(&lib_root, today, Some(30)).unwrap();
    assert_eq!(entries.len(), 2, "{entries:?}");
    for e in &entries {
        assert!(
            matches!(e.link, ArchiveLink::Version { complete: true, .. }),
            "{e:?}"
        );
        assert_eq!(e.days_left, Some(30), "{e:?}");
    }

    // The queue survives a restart.
    let reloaded = Queue::load(&lib_root).unwrap();
    assert_eq!(reloaded, queue);
}
