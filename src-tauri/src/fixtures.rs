//! Fake library for tests, `tests/` and the `fake_library` example.

use std::fs;
use std::path::Path;

use crate::manifest::{GameManifest, MANIFEST_SCHEMA, ManifestVersion, to_json};
use crate::model::Engine;
use crate::sevenzip::{ArchiveError, FakeArchive, FakeExtractor};

const SATANI: &str = "Satani_Kasumi_cant_Live_Without_You-v1.12";
const SATANI_GAME: &str = "佐谷霞巳はあなたがいないと生きられない";
const SHAMELESS: &str = "ふしだら幻想郷_v1.07";

/// Creates the messy example library under `root`. Every file contains its own relative path.
pub fn make_messy_library(root: &Path) {
    let entries = [
        "Batch nov/Alpha_v1/Alpha.exe".to_string(),
        "Batch nov/Alpha_v1/Alpha_Data/".to_string(),
        "Batch nov/Alpha_v1/UnityPlayer.dll".to_string(),
        "Batch nov/Beta-0.2/Beta.exe".to_string(),
        "Batch nov/notes.txt".to_string(),
        "Summertime V1/Summertime.exe".to_string(),
        "Summertime V1/renpy/".to_string(),
        "Summertime V1/game/saves/1-1-LT1.save".to_string(),
        "Summertime V2/Summertime.exe".to_string(),
        "Summertime V2/renpy/".to_string(),
        "Summertime V2/game/saves/2-1-LT1.save".to_string(),
        "Summertime V2/game/extras.zip".to_string(),
        "Summertime V2.zip".to_string(),
        "Summertime V3.zip".to_string(),
        "FarmDystopia[0.0.3]/FarmDystopia.exe".to_string(),
        "FarmDystopia[0.0.3]/FarmDystopia.pck".to_string(),
        "Mamatomo.zip".to_string(),
        "BigGame.part1.rar".to_string(),
        "BigGame.part2.rar".to_string(),
        format!("{SATANI}/RJ01034061/{SATANI_GAME}/Game.exe"),
        format!("{SATANI}/RJ01034061/{SATANI_GAME}/www/js/rpg_core.js"),
        format!("{SATANI}/RJ01034061/{SATANI_GAME}/www/save/file1.rpgsave"),
        format!("ShamelessGensokyoRoom/{SHAMELESS}/{SHAMELESS}.exe"),
        "Case Files ~The Wife~/Game.exe".to_string(),
        "Case Files ~The Wife~/Game.ini".to_string(),
        "Case Files ~The Wife~/Game.rgss3a".to_string(),
        "Case Files ~The Wife~/Save01.rvdata2".to_string(),
        "The world after silence v.0.8/index.html".to_string(),
        "The world after silence v.0.8/assets/js/".to_string(),
        "Nursey_Clicker_Final/Nursey Clicker.exe".to_string(),
        "pdf-pages-to-jpg/page1.jpg".to_string(),
        "Guide love and ledger.pdf".to_string(),
        "_CommonRedist/DirectX/DXSETUP.exe".to_string(),
    ];
    fs::create_dir_all(root).expect("map maken");
    for rel in &entries {
        let mut p = root.to_path_buf();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        if rel.ends_with('/') {
            fs::create_dir_all(&p).expect("submap maken");
        } else {
            fs::create_dir_all(p.parent().expect("ouder")).expect("ouder maken");
            fs::write(&p, rel.as_bytes()).expect("bestand schrijven");
        }
    }
}

fn put(root: &Path, rel: &str, content: &str) {
    let mut p = root.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    fs::create_dir_all(p.parent().expect("ouder")).expect("ouder maken");
    fs::write(&p, content).expect("bestand schrijven");
}

pub fn game_json(id: &str, title: &str, folder: &str, engine: Engine) -> String {
    to_json(&GameManifest {
        schema: MANIFEST_SCHEMA,
        id: id.into(),
        title: title.into(),
        versions: vec![ManifestVersion {
            folder: folder.into(),
            version: None,
            label: None,
            engine,
            launch: None,
            user_override: false,
            added_at: 1,
            size_bytes: None,
            last_played: None,
            original_name: None,
            source_archive: None,
            file_count: None,
            playtime_secs: 0,
            extra: Default::default(),
        }],
        default_version: None,
        save_dir_override: None,
        sources: Vec::new(),
        tags: Vec::new(),
        description: None,
        developer: None,
        last_played: None,
        playtime_secs: 0,
        added_at: 1,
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
    })
}

/// Organized library for the import tests: two games in `common`, three fake files in `inbox`
/// (content = own name), empty `archive` and `.launcher`.
pub fn make_import_library(root: &Path) {
    let g = "common/Gladiator Who Fucks";
    put(
        root,
        &format!("{g}/game.json"),
        &game_json(
            "11111111-1111-4111-8111-111111111111",
            "Gladiator Who Fucks",
            "Gladiator_Who_Fucks-pc",
            Engine::RenPy,
        ),
    );
    let v = format!("{g}/Gladiator_Who_Fucks-pc");
    put(root, &format!("{v}/Gladiator Who Fucks.exe"), "exe");
    put(root, &format!("{v}/renpy/x.py"), "py");
    put(root, &format!("{v}/game/script.rpy"), "rpy");
    put(root, &format!("{v}/game/saves/1-1-LT1.save"), "oud1");
    put(root, &format!("{v}/game/saves/2-1-LT1.save"), "oud2");
    let t = "common/TameIt2";
    put(
        root,
        &format!("{t}/game.json"),
        &game_json(
            "22222222-2222-4222-8222-222222222222",
            "TameIt2",
            "TameIt2",
            Engine::Unity,
        ),
    );
    for f in [
        "TameIt2.exe",
        "UnityPlayer.dll",
        "TameIt2_Data/app.info",
        "UnityCrashHandler64.exe",
    ] {
        put(root, &format!("{t}/TameIt2/{f}"), f);
    }
    for name in [
        "Gladiator Who Fucks v0.9.rar",
        "TameIt2-prod-PC-0.13.0.239.7z",
        "pdf-pages-to-jpg.zip",
    ] {
        put(root, &format!("inbox/{name}"), name);
    }
    fs::create_dir_all(root.join("archive")).expect("archive");
    fs::create_dir_all(root.join(".launcher")).expect("launcher");
}

/// Organized library for the phase 4 test: Hex (NW.js), Noel (RPG Maker MZ in `package.nw`, with a
/// walkthrough in the game folder), HDUN (Ren'Py), Love and Ledger (bare exe) and Elven Watcher
/// (Unity). `Guide love and ledger.pdf` goes in `bron`, a folder outside the library.
pub fn make_phase4_library(root: &Path, bron: &Path) {
    let games: [(&str, &str, &str, Engine, &str); 5] = [
        (
            "Hex",
            "0.4.2",
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            Engine::NwJs,
            "Hex",
        ),
        (
            "Noel",
            "1.3.0",
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            Engine::RpgMakerMz,
            "Noel",
        ),
        (
            "HDUN",
            "1.0",
            "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
            Engine::RenPy,
            "HDUN",
        ),
        (
            "Love and Ledger - Weimar",
            "1.1",
            "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
            Engine::Unknown,
            "Love and Ledger - Weimar",
        ),
        (
            "Elven Watcher",
            "Demo",
            "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
            Engine::Unity,
            "Elven Watcher",
        ),
    ];
    for (folder, version, id, engine, title) in games {
        put(
            root,
            &format!("common/{folder}/game.json"),
            &game_json(id, title, version, engine),
        );
    }
    let hex = "common/Hex/0.4.2";
    for f in ["Hex.exe", "nw.dll", "icudtl.dat"] {
        put(root, &format!("{hex}/{f}"), f);
    }
    put(root, &format!("{hex}/package.json"), r#"{"name":"hex"}"#);

    let noel = "common/Noel/1.3.0/Noel_v1.3.0";
    put(root, &format!("{noel}/Game.exe"), "exe");
    put(
        root,
        &format!("{noel}/package.nw/js/rmmz_core.js"),
        "// core",
    );
    put(
        root,
        &format!("{noel}/package.nw/package.json"),
        r#"{"name":"noel","main":"index.html"}"#,
    );
    put(
        root,
        &format!(
            "{noel}/\u{3010}\u{95b2}\u{89a7}\u{6ce8}\u{610f}\u{30fb}SPOILER\u{3011}\u{653b}\u{7565}\u{30ac}\u{30a4}\u{30c9}_Walkthrough.txt"
        ),
        "walkthrough",
    );

    let hdun = "common/HDUN/1.0/HDUN-1.0-pc";
    put(root, &format!("{hdun}/HDUN.exe"), "exe");
    put(root, &format!("{hdun}/renpy/common.py"), "py");
    put(
        root,
        &format!("{hdun}/game/options.rpy"),
        "define config.save_directory = \"HDUN-1792808682\"\n",
    );

    let ll = "common/Love and Ledger - Weimar/1.1";
    put(root, &format!("{ll}/Love and Ledger.exe"), "exe");
    put(root, &format!("{ll}/readme.txt"), "leesmij");

    let ew = "common/Elven Watcher/Demo/Elven Watcher Demo";
    for f in ["Elven Watcher.exe", "UnityPlayer.dll"] {
        put(root, &format!("{ew}/{f}"), f);
    }
    put(
        root,
        &format!("{ew}/Elven Watcher_Data/app.info"),
        "Sand Traveler\nElven Watcher Demo v0.2\n",
    );

    fs::create_dir_all(root.join(".launcher")).expect("launcher");
    put(bron, "Guide love and ledger.pdf", "%PDF-1.4 nep");
}

fn fake(files: &[(&str, &str)]) -> FakeArchive {
    FakeArchive {
        files: files
            .iter()
            .map(|(p, c)| (p.to_string(), c.as_bytes().to_vec()))
            .collect(),
        ..Default::default()
    }
}

/// Fake extractor with the archives from `make_import_library` plus a few tricky cases.
pub fn import_fake_archives() -> FakeExtractor {
    let mut ex = FakeExtractor::default();
    let sat = "Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061";
    let sat_game = format!("{sat}/{SATANI_GAME}");
    let mut add = |name: &str, a: FakeArchive| {
        ex.archives.insert(name.to_string(), a);
    };
    let gl = "Gladiator_Who_Fucks-0.9-pc";
    add(
        "gladiator who fucks v0.9.rar",
        fake(&[
            ("README.txt", "lees mij"),
            (&format!("{gl}/Gladiator Who Fucks.exe"), "exe"),
            (&format!("{gl}/renpy/x.py"), "py"),
            (&format!("{gl}/game/script.rpy"), "rpy"),
            (&format!("{gl}/game/saves/1-1-LT1.save"), "nieuw"),
        ]),
    );
    add(
        "tameit2-prod-pc-0.13.0.239.7z",
        fake(&[
            ("TameIt2/TameIt2.exe", "exe"),
            ("TameIt2/UnityPlayer.dll", "dll"),
            ("TameIt2/TameIt2_Data/app.info", "info"),
            ("TameIt2/UnityCrashHandler64.exe", "crash"),
        ]),
    );
    add(
        "pdf-pages-to-jpg.zip",
        fake(&[("page1.jpg", "1"), ("page2.jpg", "2")]),
    );
    add(
        "satani_kasumi_cant_live_without_you-v1.12.zip",
        fake(&[
            (&format!("{sat}/readme.txt"), "leesmij"),
            (&format!("{sat_game}/Game.exe"), "exe"),
            (&format!("{sat_game}/www/js/rpg_core.js"), "js"),
            (&format!("{sat_game}/www/save/file1.rpgsave"), "save"),
        ]),
    );
    add(
        "twin pack.zip",
        fake(&[
            ("GameA_v1/GameA.exe", "a"),
            ("GameB_v2/GameB.exe", "b"),
            ("Manual.pdf", "pdf"),
        ]),
    );
    add(
        "site pw.7z",
        FakeArchive {
            password: Some("ryuugames.com".into()),
            ..fake(&[("Site Pw/Site Pw.exe", "exe")])
        },
    );
    add(
        "site pw plain.zip",
        FakeArchive {
            password: Some("kimochi.info".into()),
            header_encrypted: false,
            ..fake(&[("Site Plain/Site Plain.exe", "exe")])
        },
    );
    add(
        "own pw.7z",
        FakeArchive {
            password: Some("mijn eigen".into()),
            ..fake(&[("Own Pw/Own Pw.exe", "exe")])
        },
    );
    add(
        "geheim.7z",
        FakeArchive {
            password: Some("geheim".into()),
            ..fake(&[("Geheim/Geheim.exe", "exe")])
        },
    );
    add(
        "kapot.zip",
        FakeArchive {
            fail: Some(ArchiveError::Corrupt("CRC Failed : Game.exe".into())),
            ..fake(&[("Game.exe", "exe")])
        },
    );
    ex
}
