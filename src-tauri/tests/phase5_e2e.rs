//! End-to-end phase 5: metadata worker with a fake fetcher (HTML fixtures per URL, small PNGs),
//! on a temporary library. No network; never touches real user data.
#![cfg(feature = "fixtures")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pgame_launcher_lib::commands::AppState;
use pgame_launcher_lib::fixtures::game_json;
use pgame_launcher_lib::library::Library;
use pgame_launcher_lib::manifest::{GameManifest, MetaState, read_manifest};
use pgame_launcher_lib::model::Engine;
use pgame_launcher_lib::scrape::worker::{
    MetaUi, Outcome, cache_dir, process_game, run_next, scan_all, set_field,
};
use pgame_launcher_lib::scrape::{Fetcher, ScrapeError};

const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
const TOWN: &str = "Monster Girl Town";
const AMBIGUOUS: &str = "Monster Girl Conquest Records Battle";
const MISSING: &str = "Zzyzx Quux";
const OTOMI_PAGE: &str = "https://otomi-games.com/monster-girl-town/";

fn fixture(rel: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scrape")
        .join(rel);
    fs::read_to_string(p).unwrap()
}

/// Responses per URL prefix (first hit wins); everything unknown is `NotFound`.
struct Fake {
    routes: Vec<(String, String)>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Fake {
        let routes = vec![
            (
                "https://otomi-games.com/?s=Zzyzx",
                "otomi/search_empty.html",
            ),
            ("https://otomi-games.com/?s=", "otomi/search_results.html"),
            (OTOMI_PAGE, "otomi/game.html"),
            ("https://www.ryuugames.com/?s=", "ryuu/search_empty.html"),
            ("https://kimochi.info/?s=", "kimochi/search_empty.html"),
        ];
        Fake {
            routes: routes
                .into_iter()
                .map(|(u, f)| (u.to_string(), fixture(f)))
                .collect(),
            calls: Mutex::new(Vec::new()),
        }
    }
    fn count(&self, prefix: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|u| u.starts_with(prefix))
            .count()
    }
}

impl Fetcher for Fake {
    fn get_text(&self, url: &str, _: usize) -> Result<String, ScrapeError> {
        self.calls.lock().unwrap().push(url.to_string());
        self.routes
            .iter()
            .find(|(p, _)| url.starts_with(p.as_str()))
            .map(|(_, h)| h.clone())
            .ok_or(ScrapeError::NotFound)
    }
    fn get_bytes(&self, url: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
        self.calls.lock().unwrap().push(url.to_string());
        Ok((PNG.to_vec(), "image/png".into()))
    }
}

struct NoUi;
impl MetaUi for NoUi {
    fn changed(&self, _: i64) {}
    fn progress(&self, _: usize, _: usize) {}
}

struct Lab {
    _d: tempfile::TempDir,
    state: AppState,
    root: PathBuf,
    fake: Arc<Fake>,
}

fn lab() -> Lab {
    let d = tempfile::tempdir().unwrap();
    for (g, dev) in [
        (TOWN, Some("Studio 404")),
        (AMBIGUOUS, None),
        (MISSING, None),
    ] {
        let dir = d.path().join("common").join(g);
        fs::create_dir_all(dir.join("1.0")).unwrap();
        fs::write(dir.join("1.0").join("Game.exe"), b"x").unwrap();
        let mut json: serde_json::Value =
            serde_json::from_str(&game_json(g, g, "1.0", Engine::Unknown)).unwrap();
        if let Some(dev) = dev {
            json["developer"] = dev.into();
        }
        fs::write(dir.join("game.json"), json.to_string()).unwrap();
    }
    let mut lib = Library::open(d.path(), "pc-a").unwrap();
    lib.rescan().unwrap();
    let state = AppState::new(d.path().join("cfg"), Some(lib), None);
    let root = d.path().to_path_buf();
    let fake = Arc::new(Fake::new());
    state.meta.set_fetcher(&root, fake.clone());
    Lab {
        _d: d,
        state,
        root,
        fake,
    }
}

fn gid(state: &AppState, folder: &str) -> i64 {
    state
        .library
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .game_id_by_folder(folder)
        .unwrap()
        .unwrap()
}

fn man(l: &Lab, folder: &str) -> GameManifest {
    read_manifest(&l.root.join("common").join(folder))
        .unwrap()
        .unwrap()
}

fn media_files(l: &Lab, folder: &str) -> Vec<String> {
    let dir = l.root.join("common").join(folder).join("_media");
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<String> = rd
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// A refresh may replace own files under a new name, but the count stays
/// the same and `_media` contains exactly what `game.json` names (no stragglers).
fn assert_media_matches_disk(l: &Lab, folder: &str, expected: usize) {
    let media = man(l, folder).media.unwrap();
    let mut listed = media.screenshots.clone();
    listed.extend(media.cover);
    listed.sort();
    let on_disk = media_files(l, folder);
    assert_eq!(on_disk, listed);
    assert_eq!(on_disk.len(), expected);
}

/// All files under `dir` with their bytes (for comparing a tree).
fn snapshot(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            snapshot(&p, out);
        } else {
            out.push((p.clone(), fs::read(&p).unwrap_or_default()));
        }
    }
}

/// Drains the queue like the background thread does.
fn drain(l: &Lab) {
    while run_next(&l.state, &NoUi) {}
}

#[test]
fn scan_links_sure_asks_choice_and_reports_not_found() {
    let l = lab();
    assert_eq!(scan_all(&l.state).unwrap(), 3);
    drain(&l);

    // Certain: linked with fields, source and media.
    let m = man(&l, TOWN);
    assert_eq!(m.meta_status.as_ref().unwrap().state, MetaState::Linked);
    assert_eq!(m.sources.len(), 1);
    assert_eq!(m.sources[0].site, "otomi");
    assert_eq!(m.sources[0].url, OTOMI_PAGE);
    assert!(m.description.as_deref().is_some_and(|d| !d.is_empty()));
    assert_eq!(m.developer.as_deref(), Some("Studio 404"));
    let media = m.media.clone().unwrap();
    let cover = media.cover.clone().unwrap();
    let media_dir = l.root.join("common").join(TOWN).join("_media");
    assert!(media_dir.join(&cover).is_file());
    assert_eq!(fs::read(media_dir.join(&cover)).unwrap(), PNG);
    for s in &media.screenshots {
        assert!(media_dir.join(s).is_file());
    }
    let mut listed: Vec<String> = media.screenshots.clone();
    listed.push(cover);
    listed.sort();
    assert_eq!(
        media_files(&l, TOWN),
        listed,
        "alleen eigen bestanden in _media"
    );

    // Ambiguous: not linked, candidates file without HTML.
    let m = man(&l, AMBIGUOUS);
    assert_eq!(
        m.meta_status.as_ref().unwrap().state,
        MetaState::NeedsChoice
    );
    assert!(m.sources.is_empty() && m.media.is_none());
    let cand = cache_dir(&l.root)
        .join("candidates")
        .join(format!("{AMBIGUOUS}.json"));
    let text = fs::read_to_string(cand).unwrap();
    assert!(!text.to_lowercase().contains("<html"));
    assert!(media_files(&l, AMBIGUOUS).is_empty());

    // Nothing found.
    let m = man(&l, MISSING);
    assert_eq!(m.meta_status.as_ref().unwrap().state, MetaState::NotFound);
    assert!(m.sources.is_empty() && m.description.is_none());
}

#[test]
fn rerun_is_idempotent_and_keeps_user_edits() {
    let l = lab();
    scan_all(&l.state).unwrap();
    drain(&l);
    let town_id = gid(&l.state, TOWN);
    let before = man(&l, TOWN);
    let media_before = media_files(&l, TOWN);

    // Scan again: linked, needsChoice and notFound (< 7 days) are skipped.
    assert_eq!(scan_all(&l.state).unwrap(), 0);

    // A refresh of the linked game creates no new media or duplicate sources.
    let out = process_game(&l.state, l.fake.as_ref(), town_id).unwrap();
    assert_eq!(
        out,
        Outcome::Linked {
            site: "otomi".into()
        }
    );
    let after = man(&l, TOWN);
    let key = |m: &GameManifest| -> Vec<(String, String)> {
        m.sources
            .iter()
            .map(|s| (s.site.clone(), s.url.clone()))
            .collect()
    };
    assert_eq!(key(&after), key(&before), "geen dubbele bronnen");
    assert_media_matches_disk(&l, TOWN, media_before.len());

    // Own description stays on a later refresh.
    set_field(
        &l.state,
        town_id,
        "description",
        &serde_json::json!("Mijn eigen tekst"),
    )
    .unwrap();
    process_game(&l.state, l.fake.as_ref(), town_id).unwrap();
    let m = man(&l, TOWN);
    assert_eq!(m.description.as_deref(), Some("Mijn eigen tekst"));
    assert!(m.user_edited.iter().any(|f| f == "description"));
    assert_eq!(m.sources.len(), 1);
    assert_media_matches_disk(&l, TOWN, media_before.len());
}

#[test]
fn cache_holds_no_f95_data_and_f95_is_never_contacted() {
    let l = lab();
    scan_all(&l.state).unwrap();
    drain(&l);
    assert_eq!(l.fake.count("https://f95zone.to"), 0);
    let mut files = Vec::new();
    let cache = cache_dir(&l.root);
    if cache.is_dir() {
        snapshot(&cache, &mut files);
    }
    assert!(!files.is_empty(), "kandidatenbestand verwacht in de cache");
    let f95_thread = fixture("f95zone/thread.html");
    let f95_title = f95_thread
        .split("<title>")
        .nth(1)
        .and_then(|t| t.split("</title>").next())
        .map(|t| t.trim().to_lowercase())
        .filter(|t| t.len() > 8);
    for (p, bytes) in files {
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        for needle in ["f95zone", "_xftoken", "data-user-id"] {
            assert!(!text.contains(needle), "{needle} in {}", p.display());
        }
        if let Some(t) = &f95_title {
            assert!(!text.contains(t.as_str()), "{}", p.display());
        }
    }
}

#[test]
fn read_only_library_writes_nothing() {
    let first = lab();
    let second = Library::open(&first.root, "pc-b").unwrap();
    assert!(second.read_only());
    let st = AppState::new(first.root.join("cfg2"), Some(second), None);
    let id = gid(&st, TOWN);
    let mut before = Vec::new();
    snapshot(&first.root, &mut before);

    assert_eq!(scan_all(&st), Err(ScrapeError::ReadOnly));
    assert_eq!(
        process_game(&st, first.fake.as_ref(), id),
        Err(ScrapeError::ReadOnly)
    );
    assert!(set_field(&st, id, "tags", &serde_json::json!(["x"])).is_err());

    let mut after = Vec::new();
    snapshot(&first.root, &mut after);
    assert!(before == after, "alleen-lezen bibliotheek is gewijzigd");
    assert!(first.fake.calls.lock().unwrap().is_empty());
    assert!(!first.root.join("common").join(TOWN).join("_media").exists());
}
