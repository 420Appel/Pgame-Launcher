//! End-to-end phase 4: scan -> save folders -> attachments -> play time -> recovery -> fallback.
//! Only tempdirs, `KnownDirs::under` and `FakeProbe`; never touches real user data.
#![cfg(feature = "fixtures")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use pgame_launcher_lib::attachments::{AddDest, GameKey, add_files, game_attach_dir};
use pgame_launcher_lib::fixtures::make_phase4_library;
use pgame_launcher_lib::library::{Library, SessionCommit};
use pgame_launcher_lib::manifest::read_manifest;
use pgame_launcher_lib::model::{Engine, GameSummary};
use pgame_launcher_lib::play::proc::FakeProbe;
use pgame_launcher_lib::play::session::{SessionRecord, load_sessions};
use pgame_launcher_lib::play::tracker::{CommitResult, SessionSink, SessionView, Tracker};
use pgame_launcher_lib::saves::changed::{
    ScanBudget, changed_since, fallback_roots, needs_fallback, rank,
};
use pgame_launcher_lib::saves::known::KnownDirs;
use pgame_launcher_lib::saves::resolve::{ResolveCtx, SaveCandidate, name_keys, resolve};

const HOST: &str = "e2e-host";
const ID: &str = "20261201-101500-00ab";

/// Real sink around a `Library`: books via `commit_session`, like `StateSink` in the app.
struct LibSink {
    lib: Mutex<Library>,
    ended: Mutex<Vec<String>>,
}

impl SessionSink for LibSink {
    fn commit(&self, r: &SessionRecord, secs: u64) -> CommitResult {
        let mut lib = self.lib.lock().unwrap();
        let c = SessionCommit {
            session_id: r.id.clone(),
            game_folder: r.game_folder.clone(),
            version_folder: r.version_folder.clone(),
            started_at: r.started_at,
            secs,
        };
        match lib.commit_session(&c) {
            Ok(_) => CommitResult::Done,
            Err(e) => CommitResult::Retry(e.to_string()),
        }
    }
    fn ended(&self, r: &SessionRecord, _secs: u64) {
        self.ended.lock().unwrap().push(r.id.clone());
    }
    fn changed(&self, _views: Vec<SessionView>) {}
}

fn game<'a>(games: &'a [GameSummary], title: &str) -> &'a GameSummary {
    games
        .iter()
        .find(|g| g.title == title)
        .unwrap_or_else(|| panic!("game {title} ontbreekt"))
}

fn candidates(g: &GameSummary, known: &KnownDirs) -> Vec<SaveCandidate> {
    let v = &g.versions[0];
    let exe = match &v.target {
        Some(pgame_launcher_lib::model::LaunchTarget::Exe(p)) => Some(p.clone()),
        _ => None,
    };
    let root = pgame_launcher_lib::library::version_root(&v.path).expect("versiewortel");
    resolve(&ResolveCtx {
        version_root: &root,
        engine: v.engine,
        title: &g.title,
        exe: exe.as_deref(),
        known,
    })
}

fn has_path(c: &[SaveCandidate], p: &Path) -> bool {
    c.iter()
        .any(|x| x.path.to_string_lossy().to_lowercase() == p.to_string_lossy().to_lowercase())
}

#[test]
fn phase4_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let lib_dir = tmp.path().join("bieb");
    let bron = tmp.path().join("bron");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    make_phase4_library(&lib_dir, &bron);
    let known = KnownDirs::under(&home);

    let mut lib = Library::open(&lib_dir, HOST).unwrap();
    lib.rescan().unwrap();
    let games = lib.games().unwrap();
    assert_eq!(game(&games, "Hex").versions[0].engine, Engine::NwJs);
    assert_eq!(game(&games, "Noel").versions[0].engine, Engine::RpgMakerMz);
    assert_eq!(game(&games, "HDUN").versions[0].engine, Engine::RenPy);
    assert_eq!(
        game(&games, "Elven Watcher").versions[0].engine,
        Engine::Unity
    );

    // Save folders per engine (read-only).
    let hex = candidates(game(&games, "Hex"), &known);
    assert!(
        has_path(&hex, &known.local_appdata.join("hex").join("User Data")),
        "{hex:?}"
    );
    let noel_v = &game(&games, "Noel").versions[0];
    let noel = candidates(game(&games, "Noel"), &known);
    let noel_root = pgame_launcher_lib::library::version_root(&noel_v.path).unwrap();
    assert!(
        has_path(&noel, &noel_root.join("package.nw").join("save")),
        "{noel:?}"
    );
    let hdun = candidates(game(&games, "HDUN"), &known);
    assert!(
        has_path(&hdun, &known.appdata.join("RenPy").join("HDUN-1792808682")),
        "{hdun:?}"
    );
    let ew = candidates(game(&games, "Elven Watcher"), &known);
    assert!(
        has_path(
            &ew,
            &known
                .local_low
                .join("Sand Traveler")
                .join("Elven Watcher Demo v0.2")
        ),
        "{ew:?}"
    );
    assert!(!ew.iter().any(|c| c.exists));
    assert!(
        !home.join("Roaming").exists(),
        "resolve mag niets aanmaken in de gebruikersmappen"
    );

    // Attachments: PDF from outside the library -> automatically attached to Love and Ledger, source stays.
    let keys: Vec<GameKey> = games
        .iter()
        .map(|g| GameKey {
            game_id: g.id,
            folder: lib
                .game_dir(g.id)
                .unwrap()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            title: g.title.clone(),
        })
        .collect();
    let ll = game(&games, "Love and Ledger - Weimar").clone();
    let pdf = bron.join("Guide love and ledger.pdf");
    let report = add_files(
        &lib_dir,
        std::slice::from_ref(&pdf),
        AddDest::Pool,
        &keys,
        &|id| lib.game_dir(id).ok().flatten(),
    );
    assert_eq!(report.added.len(), 1, "{report:?}");
    assert!(report.added[0].auto && report.added[0].copied);
    assert_eq!(report.added[0].game_id, Some(ll.id));
    let ll_dir = lib.game_dir(ll.id).unwrap().unwrap();
    assert!(
        game_attach_dir(&ll_dir)
            .join("Guide love and ledger.pdf")
            .is_file()
    );
    assert!(pdf.is_file(), "de bron buiten de bieb blijft staan");

    // Play time: session of 125 s via Tracker + FakeProbe + real sink.
    let hdun_g = game(&games, "HDUN");
    let hdun_root = pgame_launcher_lib::library::version_root(&hdun_g.versions[0].path).unwrap();
    let ver_folder = "1.0".to_string();
    let rec = SessionRecord {
        id: ID.into(),
        library: lib_dir.clone(),
        game_folder: "HDUN".into(),
        version_folder: ver_folder.clone(),
        version_root: hdun_root.clone(),
        exe: None,
        started_at: 1_700_000_000,
        last_seen: 1_700_000_000,
        counted_secs: 0,
        pids: Vec::new(),
        ended: false,
        elevated: false,
    };
    let sink = LibSink {
        lib: Mutex::new(lib),
        ended: Mutex::new(Vec::new()),
    };
    let tracker = Tracker::new();
    let probe = FakeProbe::default();
    *probe.job.lock().unwrap() = Some(1);
    tracker.add(rec, Box::new(probe.clone()), 0).unwrap();
    assert!(tracker.is_running(&lib_dir, "HDUN", &ver_folder));
    let mut now = 5;
    while now <= 125 {
        tracker.tick(now, 1_700_000_000 + now as i64, &sink);
        now += 5;
    }
    assert!(tracker.any_active());
    *probe.job.lock().unwrap() = Some(0);
    while now <= 200 {
        tracker.tick(now, 1_700_000_000 + now as i64, &sink);
        now += 5;
    }
    assert!(!tracker.any_active());
    assert_eq!(*sink.ended.lock().unwrap(), vec![ID.to_string()]);
    let m = read_manifest(&lib_dir.join("common").join("HDUN"))
        .unwrap()
        .unwrap();
    assert_eq!(m.playtime_secs, 125);
    assert_eq!(m.versions[0].playtime_secs, 125);
    assert_eq!(m.recent_sessions, vec![ID.to_string()]);
    assert_eq!(m.last_played, Some(1_700_000_000));
    assert!(load_sessions(&lib_dir).unwrap().0.is_empty());

    // Recovery on a second tracker: the session file is gone, so nothing twice.
    let second = Tracker::new();
    let p = probe.clone();
    let rep = second.recover(
        &lib_dir,
        0,
        1_700_001_000,
        &move || Box::new(p.clone()),
        &sink,
    );
    assert_eq!((rep.resumed, rep.committed, rep.pending), (0, 0, 0));
    // An orphan file of the same session (crash between commit and deletion) does not count again.
    let orphan = SessionRecord {
        id: ID.into(),
        library: lib_dir.clone(),
        game_folder: "HDUN".into(),
        version_folder: ver_folder.clone(),
        version_root: hdun_root.clone(),
        exe: None,
        started_at: 1_700_000_000,
        last_seen: 1_700_000_125,
        counted_secs: 125,
        pids: Vec::new(),
        ended: true,
        elevated: false,
    };
    pgame_launcher_lib::play::session::write_session(&lib_dir, &orphan).unwrap();
    let p = probe.clone();
    let rep = second.recover(
        &lib_dir,
        0,
        1_700_001_000,
        &move || Box::new(p.clone()),
        &sink,
    );
    assert_eq!(rep.committed, 1);
    let m = read_manifest(&lib_dir.join("common").join("HDUN"))
        .unwrap()
        .unwrap();
    assert_eq!(m.playtime_secs, 125, "geen dubbele telling");
    assert_eq!(m.recent_sessions.len(), 1);

    // Fallback: Elven Watcher has no existing candidate; after a new save a proposal.
    let ew_g = game(&games, "Elven Watcher");
    assert!(needs_fallback(false, &ew));
    let saves = known
        .local_low
        .join("Sand Traveler")
        .join("Elven Watcher Demo v0.2");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("s.dat"), "save").unwrap();
    let ew_root = pgame_launcher_lib::library::version_root(&ew_g.versions[0].path).unwrap();
    let roots = fallback_roots(&known, &ew_root);
    let scan = changed_since(&roots, 0, &ScanBudget::default(), &|| 0);
    let keys = name_keys(&ew_g.title, None);
    let ranked = rank(scan, &keys);
    assert!(
        ranked.iter().any(|d| d.path == saves),
        "voorstel verwacht: {ranked:?}"
    );
    let lib = sink.lib.lock().unwrap();
    assert_eq!(lib.save_override(ew_g.id).unwrap(), None, "geen override");
    let ew_manifest = read_manifest(&lib_dir.join("common").join("Elven Watcher"))
        .unwrap()
        .unwrap();
    assert!(ew_manifest.save_dir_override.is_none());
    let _: PathBuf = ew_root;
}
