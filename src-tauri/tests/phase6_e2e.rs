//! End-to-end phase 6: main sources + supplementary sources (DLsite, VNDB) and F95 with a fake fetcher
//! (fixtures per URL), on a temporary library with four games. No network; never touches
//! real user data.
#![cfg(feature = "fixtures")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pgame_launcher_lib::commands::AppState;
use pgame_launcher_lib::fixtures::game_json;
use pgame_launcher_lib::library::Library;
use pgame_launcher_lib::manifest::{GameManifest, MetaState, read_manifest};
use pgame_launcher_lib::model::Engine;
use pgame_launcher_lib::scrape::fetch::{Body, Request};
use pgame_launcher_lib::scrape::worker::{MetaUi, run_next, scan_all, unlink};
use pgame_launcher_lib::scrape::{Fetcher, ScrapeError};
use pgame_launcher_lib::settings::{Settings, save};

const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

/// (a) RJ code in the folder name: otomi is the main source, DLsite and VNDB supplement.
const A_FOLDER: &str = "Monster Girl Town [RJ01460421]";
const A_RJ: &str = "RJ01460421";
const A_OTOMI: &str = "https://otomi-games.com/monster-girl-town/";
/// (b) F95 and kimochi both certain.
const B_TITLE: &str = "Hornies from the Deep";
const B_KIMOCHI: &str = "https://kimochi.info/hornies-from-the-deep";
/// (c) Only VNDB finds it (title + developer match exactly).
const C_TITLE: &str = "Ever17 -the out of infinity-";
/// (d) Own tags (frozen) and a known VNDB id.
const D_TITLE: &str = "Zzyzx Quux";
const D_TAG: &str = "mijn eigen tag";

fn fixture(rel: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scrape")
        .join(rel);
    fs::read_to_string(p).unwrap()
}

/// Fake fetcher: responses per URL prefix (first hit wins), VNDB via POST on the filter.
/// Everything unknown is `NotFound`.
struct Fake {
    routes: Vec<(String, String)>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Fake {
        // DLsite fixture with the code of game (a); the API "does not" exist, so the page counts.
        let dl_page = fixture("dlsite/work_page.html").replace("RJ104685", A_RJ);
        // F95 fixtures with the title of game (b), so the same threads apply to it.
        let f95_latest = fixture("f95zone/latest.json").replace("Tame It Too!", B_TITLE);
        let f95_thread = fixture("f95zone/thread.html").replace("Tame It Too!", B_TITLE);
        let routes: Vec<(String, String)> = vec![
            (
                "https://www.dlsite.com/maniax/work/=/product_id/".to_string() + A_RJ,
                dl_page,
            ),
            (
                "https://f95zone.to/sam/latest_alpha/latest_data.php".into(),
                f95_latest,
            ),
            ("https://f95zone.to/threads/223966/".into(), f95_thread),
            (A_OTOMI.into(), fixture("otomi/game.html")),
            (
                "https://otomi-games.com/?s=monster".into(),
                fixture("otomi/search_results.html"),
            ),
            (
                "https://otomi-games.com/?s=".into(),
                fixture("otomi/search_empty.html"),
            ),
            (
                "https://www.ryuugames.com/?s=".into(),
                fixture("ryuu/search_empty.html"),
            ),
            (
                "https://kimochi.info/?s=hornies".into(),
                fixture("kimochi/search_results.html"),
            ),
            (
                "https://kimochi.info/?s=".into(),
                fixture("kimochi/search_empty.html"),
            ),
            (B_KIMOCHI.into(), fixture("kimochi/game.html")),
        ];
        Fake {
            routes,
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
    fn send(&self, req: &Request, max: usize) -> Result<(String, String), ScrapeError> {
        if req.url == "https://api.vndb.org/kana/vn" {
            self.calls.lock().unwrap().push(req.url.clone());
            let Body::Json(body) = &req.body else {
                return Err(ScrapeError::NotFound);
            };
            let filter = body["filters"].to_string();
            return if filter.contains("\"id\"") && filter.contains("v17") {
                Ok((fixture("vndb/vn.json"), req.url.clone()))
            } else if filter.contains("Ever17") {
                Ok((fixture("vndb/search.json"), req.url.clone()))
            } else {
                Ok((fixture("vndb/empty.json"), req.url.clone()))
            };
        }
        self.get_text(&req.url, max).map(|t| (t, req.url.clone()))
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
    let games: [(&str, &str, Option<&str>); 4] = [
        (A_FOLDER, "Monster Girl Town", Some("Studio 404")),
        (B_TITLE, B_TITLE, None),
        (C_TITLE, C_TITLE, Some("KID")),
        (D_TITLE, D_TITLE, None),
    ];
    for (folder, title, dev) in games {
        let dir = d.path().join("common").join(folder);
        fs::create_dir_all(dir.join("1.0")).unwrap();
        fs::write(dir.join("1.0").join("Game.exe"), b"x").unwrap();
        let mut json: serde_json::Value =
            serde_json::from_str(&game_json(folder, title, "1.0", Engine::Unknown)).unwrap();
        if let Some(dev) = dev {
            json["developer"] = dev.into();
        }
        if title == D_TITLE {
            // (d): own tags, edited by the user, and a known VNDB id.
            json["tags"] = serde_json::json!([D_TAG]);
            json["userEdited"] = serde_json::json!(["tags"]);
            json["externalIds"] = serde_json::json!({"vndb": "v17"});
        }
        fs::write(dir.join("game.json"), json.to_string()).unwrap();
    }
    let mut lib = Library::open(d.path(), "pc-a").unwrap();
    lib.rescan().unwrap();
    let state = AppState::new(d.path().join("cfg"), Some(lib), None);
    let root = d.path().to_path_buf();
    let fake = Arc::new(Fake::new());
    state.meta.set_fetcher(&root, fake.clone());
    // Pages of f95zone.to go through the F95 fetcher; here the same fake fetcher.
    state.meta.set_f95_fetcher(fake.clone());
    Lab {
        _d: d,
        state,
        root,
        fake,
    }
}

fn set_f95(l: &Lab, on: bool) {
    save(
        &l.state.settings_dir,
        &Settings {
            f95_enabled: on,
            ..Default::default()
        },
    )
    .unwrap();
}

fn gid(l: &Lab, folder: &str) -> i64 {
    l.state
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

fn sites(m: &GameManifest) -> Vec<String> {
    m.sources.iter().map(|s| s.site.clone()).collect()
}

/// Fields whose origin is `site`.
fn fields_of(m: &GameManifest, site: &str) -> Vec<String> {
    m.field_sources
        .iter()
        .filter(|(_, s)| s.as_str() == site)
        .map(|(f, _)| f.clone())
        .collect()
}

/// Drains the queue like the background thread does.
fn drain(l: &Lab) {
    while run_next(&l.state, &NoUi) {}
}

/// The manifest as JSON without timestamps, to compare two runs.
fn stable(m: &GameManifest) -> serde_json::Value {
    let mut v = serde_json::to_value(m).unwrap();
    if let Some(s) = v["sources"].as_array_mut() {
        for x in s {
            x.as_object_mut().unwrap().remove("fetchedAt");
        }
    }
    if let Some(s) = v["metaStatus"].as_object_mut() {
        s.remove("checkedAt");
    }
    v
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

const ALL: [&str; 4] = [A_FOLDER, B_TITLE, C_TITLE, D_TITLE];

#[test]
fn main_source_with_dlsite_and_vndb_supplements() {
    let l = lab();
    scan_all(&l.state).unwrap();
    drain(&l);

    let m = man(&l, A_FOLDER);
    assert_eq!(m.meta_status.as_ref().unwrap().state, MetaState::Linked);
    let s = sites(&m);
    assert_eq!(s[0], "otomi", "{s:?}");
    assert!(s.contains(&"dlsite".to_string()), "{s:?}");
    // Without a VNDB id or title match: VNDB does not belong here (no title/developer equal).
    assert!(!s.contains(&"vndb".to_string()), "{s:?}");
    // The main source keeps its fields; DLsite only supplements.
    assert_eq!(m.field_sources.get("description").unwrap(), "otomi");
    assert_eq!(m.developer.as_deref(), Some("Studio 404"));
    assert!(
        !fields_of(&m, "dlsite").is_empty(),
        "DLsite vult minstens een leeg veld: {:?}",
        m.field_sources
    );
    assert_eq!(m.external_ids.get("rj").map(String::as_str), Some(A_RJ));
    // Every source field comes from a linked source.
    for site in m.field_sources.values() {
        assert!(s.contains(site), "{site} niet gekoppeld: {s:?}");
    }
    assert!(l.fake.count("https://www.dlsite.com/maniax/work/") >= 1);
}

#[test]
fn f95_wins_over_kimochi_and_keeps_it_as_second_link() {
    let l = lab();
    let id = gid(&l, B_TITLE);
    // First only kimochi (F95 is off): kimochi becomes the main source.
    set_f95(&l, false);
    l.state.meta.enqueue(&l.root, &[id]);
    drain(&l);
    let m = man(&l, B_TITLE);
    assert_eq!(sites(&m), ["kimochi"]);
    assert_eq!(
        l.fake.count("https://f95zone.to"),
        0,
        "F95 uit: geen verzoek"
    );

    // Then F95 on: the F95 side search links F95 and F95 takes precedence.
    set_f95(&l, true);
    l.state.meta.enqueue(&l.root, &[id]);
    drain(&l);
    let m = man(&l, B_TITLE);
    let s = sites(&m);
    assert!(s.contains(&"f95".to_string()), "{s:?}");
    assert!(s.contains(&"kimochi".to_string()), "{s:?}");
    assert_eq!(m.meta_status.as_ref().unwrap().state, MetaState::Linked);
    // F95 is the main source: the description comes from F95.
    assert_eq!(m.field_sources.get("description").unwrap(), "f95");
}

#[test]
fn only_vndb_sure_is_promoted_to_main_source() {
    let l = lab();
    scan_all(&l.state).unwrap();
    drain(&l);
    let m = man(&l, C_TITLE);
    assert_eq!(sites(&m), ["vndb"]);
    assert_eq!(m.meta_status.as_ref().unwrap().state, MetaState::Linked);
    assert_eq!(m.field_sources.get("description").unwrap(), "vndb");
    assert!(!m.tags.is_empty());
    assert_eq!(m.tag_sources.keys().collect::<Vec<_>>(), ["vndb"]);
    assert_eq!(m.external_ids.get("vndb").map(String::as_str), Some("v17"));
    assert!(m.media.as_ref().is_some_and(|x| x.cover.is_some()));
}

#[test]
fn user_edited_tags_stay_frozen() {
    let l = lab();
    scan_all(&l.state).unwrap();
    drain(&l);
    let m = man(&l, D_TITLE);
    // VNDB is linked via the id and supplements the rest ...
    assert_eq!(sites(&m), ["vndb"]);
    assert!(m.description.is_some());
    // ... but the tag list stays exactly the user's.
    assert_eq!(m.tags, [D_TAG]);
    assert!(
        m.tag_sources.values().flatten().all(|t| t != "Mystery"),
        "{:?}",
        m.tag_sources
    );
    assert!(m.user_edited.iter().any(|f| f == "tags"));
}

#[test]
fn rerun_is_idempotent() {
    let l = lab();
    set_f95(&l, true);
    scan_all(&l.state).unwrap();
    drain(&l);
    let before: BTreeMap<&str, serde_json::Value> =
        ALL.iter().map(|f| (*f, stable(&man(&l, f)))).collect();
    let media_before: BTreeMap<&str, Vec<String>> =
        ALL.iter().map(|f| (*f, media_files(&l, f))).collect();

    // Everything in the queue once more, including the already linked games.
    let ids: Vec<i64> = ALL.iter().map(|f| gid(&l, f)).collect();
    l.state.meta.enqueue(&l.root, &ids);
    drain(&l);

    for f in ALL {
        assert_eq!(stable(&man(&l, f)), before[f], "{f} wijzigde bij herhalen");
        assert_eq!(media_files(&l, f).len(), media_before[f].len(), "{f}");
    }
}

#[test]
fn unlinking_dlsite_removes_only_its_fields() {
    let l = lab();
    scan_all(&l.state).unwrap();
    drain(&l);
    let id = gid(&l, A_FOLDER);
    let before = man(&l, A_FOLDER);
    let dl_fields = fields_of(&before, "dlsite");
    assert!(!dl_fields.is_empty());

    unlink(&l.state, id, "dlsite").unwrap();
    let after = man(&l, A_FOLDER);
    assert_eq!(sites(&after), ["otomi"]);
    assert!(fields_of(&after, "dlsite").is_empty());
    assert!(!after.tag_sources.contains_key("dlsite"));
    // What came from the main source stays.
    for f in fields_of(&before, "otomi") {
        assert_eq!(after.field_sources.get(&f).unwrap(), "otomi", "{f}");
    }
    assert_eq!(after.description, before.description);
    assert_eq!(after.developer, before.developer);
    assert_eq!(
        after.tag_sources.get("otomi"),
        before.tag_sources.get("otomi")
    );
    assert_eq!(after.meta_status.as_ref().unwrap().state, MetaState::Linked);

    // A new supplement round does not bring DLsite back by itself: the user unlinked it.
    l.state.meta.enqueue(&l.root, &[id]);
    drain(&l);
    assert_eq!(sites(&man(&l, A_FOLDER)), ["otomi"]);
}
