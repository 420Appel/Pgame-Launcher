//! Peeling extracted archives and analysis: which game(s) are in there?
//! Read-only; nothing is moved or deleted.

use crate::fsops::extended;
use crate::i18n::tr;
use crate::model::Engine;
use crate::scan::engine::detect_engine;
use crate::scan::exe::is_helper_exe;
use crate::scan::walk::{WalkResult, find_game_roots_detailed};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct FoundGame {
    /// What moves as the version folder.
    pub unit: PathBuf,
    /// Game root.
    pub root: PathBuf,
    pub engine: Engine,
    pub name_source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Analysis {
    /// Games sorted by unit path.
    Games {
        games: Vec<FoundGame>,
        extras: Vec<PathBuf>,
    },
    NotAGame {
        detail: String,
    },
    Unclear {
        games: Vec<FoundGame>,
        unknown: Vec<PathBuf>,
    },
}

const EXTRA_EXTS: [&str; 13] = [
    "pdf", "txt", "md", "rtf", "doc", "docx", "nfo", "url", "jpg", "jpeg", "png", "gif", "webp",
];
const MAX_EXTRA_DIR_FILES: usize = 50;
const MAX_EXTRA_DIR_DEPTH: usize = 2;

/// Junk from archivers and Windows (case-insensitive).
pub fn is_junk(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "__macosx" | ".ds_store" | "thumbs.db" | "desktop.ini"
    )
}

fn ext_of(name: &str) -> Option<String> {
    name.rsplit_once('.').map(|(_, e)| e.to_lowercase())
}

/// Loose attachment: documentation or image.
pub fn is_extra_file(name: &str) -> bool {
    ext_of(name).is_some_and(|e| EXTRA_EXTS.contains(&e.as_str()))
}

/// Directory entries of `dir` as (name, path); the path is `dir.join(name)`, so in
/// the same form as `dir` (the fs call itself goes through `fsops::extended`).
/// Note: `detect_engine` and the walker read with plain paths; so for paths
/// > 260 characters pass an `fsops::extended` path (output paths keep that form).
fn read_entries(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for e in fs::read_dir(extended(dir))? {
        let name = e?.file_name();
        out.push((name.to_string_lossy().into_owned(), dir.join(name)));
    }
    Ok(out)
}

fn is_dir(p: &Path) -> bool {
    extended(p).is_dir()
}

fn extra_dir_walk(dir: &Path, depth: usize, count: &mut usize) -> bool {
    let Ok(entries) = read_entries(dir) else {
        return false;
    };
    for (name, p) in entries {
        if is_junk(&name) {
            continue;
        }
        if is_dir(&p) {
            if depth >= MAX_EXTRA_DIR_DEPTH || !extra_dir_walk(&p, depth + 1, count) {
                return false;
            }
        } else {
            *count += 1;
            if *count > MAX_EXTRA_DIR_FILES || !is_extra_file(&name) {
                return false;
            }
        }
    }
    true
}

/// Folder with only attachments: at most 50 files, all extras or junk,
/// no subfolder deeper than 2.
pub fn is_extra_dir(dir: &Path) -> bool {
    extra_dir_walk(dir, 0, &mut 0)
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// (folders, files), junk omitted, sorted.
fn children_without_junk(dir: &Path) -> io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for (name, p) in read_entries(dir)? {
        if is_junk(&name) {
            continue;
        }
        if is_dir(&p) {
            dirs.push(p);
        } else {
            files.push(p);
        }
    }
    dirs.sort();
    files.sort();
    Ok((dirs, files))
}

fn has_non_helper_exe(dir: &Path) -> bool {
    read_entries(dir).is_ok_and(|es| {
        es.iter().any(|(name, p)| {
            let l = name.to_lowercase();
            l.ends_with(".exe") && extended(p).is_file() && !is_helper_exe(&l)
        })
    })
}

/// Is `dir` itself a game root (engine, non-helper exe or index.html)?
fn is_game_root(dir: &Path) -> bool {
    detect_engine(dir) != Engine::Unknown || has_non_helper_exe(dir)
}

/// Peels away single intermediate folders. Stops at a folder that is itself a game root.
pub fn peel(extract_dir: &Path) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let (mut cur, mut extras) = (extract_dir.to_path_buf(), Vec::new());
    loop {
        let (dirs, files) = children_without_junk(&cur)?;
        if !is_game_root(&cur)
            && dirs.len() == 1
            && files.iter().all(|f| is_extra_file(&name_of(f)))
        {
            extras.extend(files);
            cur = dirs[0].clone();
            continue;
        }
        return Ok((cur, extras));
    }
}

/// `name_source` of a unit: empty string if the unit is the staging itself.
fn unit_name(unit: &Path, s: &Path) -> String {
    if unit == s {
        String::new()
    } else {
        name_of(unit)
    }
}

fn extension_summary(dir: &Path) -> String {
    fn walk(dir: &Path, n: &mut usize, exts: &mut std::collections::BTreeSet<String>) {
        let Ok(entries) = read_entries(dir) else {
            return;
        };
        for (name, p) in entries {
            if is_junk(&name) {
                continue;
            }
            if is_dir(&p) {
                walk(&p, n, exts);
            } else {
                *n += 1;
                exts.insert(ext_of(&name).unwrap_or_else(|| tr("pipe.no_extension_short", &[])));
            }
        }
    }
    let (mut n, mut exts) = (0, std::collections::BTreeSet::new());
    walk(dir, &mut n, &mut exts);
    let list = exts.into_iter().collect::<Vec<_>>().join(", ");
    if list.is_empty() {
        tr("unpeel.none_found", &[("n", &n.to_string())])
    } else {
        tr(
            "unpeel.none_found_list",
            &[("n", &n.to_string()), ("list", &list)],
        )
    }
}

/// Folders the walker always skips and that can be ignored here (not extra,
/// not unknown).
const IGNORABLE_DIRS: [&str; 4] = ["_commonredist", "redist", "directx", "__macosx"];
/// Skipped by the walker, but with user content: count as extras.
const ATTACHMENT_DIRS: [&str; 3] = ["_attachments", "_bijlagen", "_media"];

fn is_empty_dir(p: &Path) -> bool {
    read_entries(p).is_ok_and(|e| e.is_empty())
}

/// Sorts the children of `dir` that are not units: extras to `extras`,
/// unknown ones to `unknown`, junk/empty/always-skip folders ignored.
/// A folder above a unit is searched instead of skipped.
fn classify_beside_units(
    dir: &Path,
    games: &[FoundGame],
    extras: &mut Vec<PathBuf>,
    unknown: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let (dirs, files) = children_without_junk(dir)?;
    for p in dirs {
        if games.iter().any(|g| g.unit == p) {
            continue;
        }
        let lname = name_of(&p).to_lowercase();
        if games.iter().any(|g| g.unit.starts_with(&p)) {
            classify_beside_units(&p, games, extras, unknown)?;
        } else if is_empty_dir(&p) {
            // ignore
        } else if ATTACHMENT_DIRS.contains(&lname.as_str()) {
            // User attachments: keep, never ignore.
            extras.push(p);
        } else if IGNORABLE_DIRS.contains(&lname.as_str()) {
            // ignore
        } else if is_extra_dir(&p) {
            extras.push(p);
        } else {
            unknown.push(p);
        }
    }
    for p in files {
        if is_extra_file(&name_of(&p)) {
            extras.push(p);
        } else {
            unknown.push(p);
        }
    }
    Ok(())
}

/// Analyses an extracted staging: which game(s), which attachments.
pub fn analyze_staging(extract_dir: &Path) -> io::Result<Analysis> {
    let s = extract_dir;
    let (w, peel_extras) = peel(s)?;
    if is_game_root(&w) {
        let game = FoundGame {
            unit: w.clone(),
            root: w.clone(),
            engine: detect_engine(&w),
            name_source: unit_name(&w, s),
        };
        return Ok(Analysis::Games {
            games: vec![game],
            extras: peel_extras,
        });
    }
    let walked = find_game_roots_detailed(&w)?;
    analyze_walked(s, &w, peel_extras, walked)
}

/// Second half of `analyze_staging`, separate from the walker so tests can pass in a
/// synthetic `WalkResult` (e.g. with unreadable folders).
fn analyze_walked(
    s: &Path,
    w: &Path,
    peel_extras: Vec<PathBuf>,
    walked: WalkResult,
) -> io::Result<Analysis> {
    let (roots, unreadable) = (walked.roots, walked.unreadable);
    if roots.is_empty() && unreadable.is_empty() {
        return Ok(Analysis::NotAGame {
            detail: extension_summary(w),
        });
    }
    let mut games: Vec<FoundGame> = roots
        .iter()
        .map(|r| FoundGame {
            unit: r.unit.clone(),
            root: r.path.clone(),
            engine: r.engine,
            name_source: unit_name(&r.unit, s),
        })
        .collect();
    games.sort_by(|a, b| a.unit.cmp(&b.unit));

    // Sort everything next to the units; folders above units are searched.
    let mut extras = peel_extras.clone();
    let mut unknown = Vec::new();
    classify_beside_units(w, &games, &mut extras, &mut unknown)?;

    // Unreadable folders: never silently continue; the user decides.
    if !unreadable.is_empty() {
        unknown.extend(unreadable);
        unknown.sort();
        unknown.dedup();
        return Ok(Analysis::Unclear { games, unknown });
    }

    if games.len() == 1 {
        if unknown.is_empty() {
            return Ok(Analysis::Games { games, extras });
        }
        // Conservative: everything moves together with W as a unit.
        let g = &games[0];
        let game = FoundGame {
            unit: w.to_path_buf(),
            root: g.root.clone(),
            engine: g.engine,
            name_source: unit_name(w, s),
        };
        return Ok(Analysis::Games {
            games: vec![game],
            extras: peel_extras,
        });
    }
    if unknown.is_empty() {
        Ok(Analysis::Games { games, extras })
    } else {
        Ok(Analysis::Unclear { games, unknown })
    }
}

/// Action "as one game": W as a unit, the first root (or W itself) as root.
pub fn analyze_as_one(extract_dir: &Path) -> io::Result<FoundGame> {
    let (w, _) = peel(extract_dir)?;
    let root = if is_game_root(&w) {
        w.clone()
    } else {
        find_game_roots_detailed(&w)?
            .roots
            .into_iter()
            .map(|r| r.path)
            .min()
            .unwrap_or_else(|| w.clone())
    };
    Ok(FoundGame {
        engine: detect_engine(&root),
        name_source: unit_name(&w, extract_dir),
        unit: w,
        root,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::make_tree;

    fn tree(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let s = d.path().join("x");
        make_tree(&s, files);
        (d, s)
    }

    fn games(a: Analysis) -> (Vec<FoundGame>, Vec<PathBuf>) {
        match a {
            Analysis::Games { games, extras } => (games, extras),
            other => panic!("verwachtte Games, kreeg {other:?}"),
        }
    }

    #[test]
    fn peel_single_wrappers() {
        let (_d, s) = tree(&["A/B/C/Game.exe", "A/B/C/Game.ini", "A/B/C/Game.rgss3a"]);
        let (w, extras) = peel(&s).unwrap();
        assert_eq!(w, s.join("A/B/C"));
        assert!(extras.is_empty());
    }

    #[test]
    fn peel_stops_at_game_root() {
        let (_d, s) = tree(&["G/G.exe", "G/sub/data.bin"]);
        let (w, _) = peel(&s).unwrap();
        assert_eq!(w, s.join("G"));
    }

    #[test]
    fn peel_collects_extras() {
        let (_d, s) = tree(&["W/readme.txt", "W/Game/Game.exe"]);
        let (w, extras) = peel(&s).unwrap();
        assert_eq!(w, s.join("W/Game"));
        assert_eq!(extras, vec![s.join("W/readme.txt")]);
    }

    #[test]
    fn peel_deep_satani() {
        let (_d, s) = tree(&[
            "Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061/readme.txt",
            "Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061/佐谷霞巳はあなたがいないと生きられない/Game.exe",
            "Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061/佐谷霞巳はあなたがいないと生きられない/www/js/rpg_core.js",
            "Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061/佐谷霞巳はあなたがいないと生きられない/www/save/file1.rpgsave",
        ]);
        let rj = s.join("Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061");
        let jp = rj.join("佐谷霞巳はあなたがいないと生きられない");
        let (games, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unit, jp);
        assert_eq!(games[0].root, jp);
        assert_eq!(games[0].engine, Engine::RpgMakerMv);
        assert_eq!(extras, vec![rj.join("readme.txt")]);
    }

    #[test]
    fn renpy_root_is_unit() {
        let (_d, s) = tree(&[
            "Gladiator_Who_Fucks-0.9-pc/Gladiator Who Fucks.exe",
            "Gladiator_Who_Fucks-0.9-pc/renpy/x.py",
            "Gladiator_Who_Fucks-0.9-pc/game/script.rpy",
            "Gladiator_Who_Fucks-0.9-pc/lib/",
        ]);
        let g = s.join("Gladiator_Who_Fucks-0.9-pc");
        let (games, _) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unit, g);
        assert_eq!(games[0].engine, Engine::RenPy);
        assert_eq!(games[0].name_source, "Gladiator_Who_Fucks-0.9-pc");
    }

    #[test]
    fn extras_beside_game() {
        let (_d, s) = tree(&[
            "Pack/Game/Game.exe",
            "Pack/FAQ/faq.txt",
            "Pack/Walkthrough.pdf",
        ]);
        let p = s.join("Pack");
        let (games, mut extras) = games(analyze_staging(&s).unwrap());
        extras.sort();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unit, p.join("Game"));
        assert_eq!(extras, vec![p.join("FAQ"), p.join("Walkthrough.pdf")]);
    }

    #[test]
    fn unknown_sibling_keeps_everything() {
        let (_d, s) = tree(&["Pack/Game/Game.exe", "Pack/Data/level.bin"]);
        let p = s.join("Pack");
        let (games, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unit, p);
        assert_eq!(games[0].root, p.join("Game"));
        assert_eq!(games[0].name_source, "Pack");
        assert!(extras.is_empty());
    }

    #[test]
    fn junk_ignored() {
        let (_d, s) = tree(&["__MACOSX/G/._G.exe", "Thumbs.db", "G/G.exe"]);
        let (w, _) = peel(&s).unwrap();
        assert_eq!(w, s.join("G"));
    }

    #[test]
    fn two_games_in_one_archive() {
        let (_d, s) = tree(&["GameA/GameA.exe", "GameB v2/GameB.exe", "Manual.pdf"]);
        let (games, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].name_source, "GameA");
        assert_eq!(games[1].name_source, "GameB v2");
        assert_eq!(extras, vec![s.join("Manual.pdf")]);
    }

    #[test]
    fn two_games_plus_unknown_is_unclear() {
        let (_d, s) = tree(&[
            "GameA/GameA.exe",
            "GameB v2/GameB.exe",
            "Manual.pdf",
            "patch.bin",
        ]);
        match analyze_staging(&s).unwrap() {
            Analysis::Unclear { games, unknown } => {
                assert_eq!(games.len(), 2);
                assert_eq!(unknown, vec![s.join("patch.bin")]);
            }
            other => panic!("verwachtte Unclear, kreeg {other:?}"),
        }
    }

    #[test]
    fn pictures_only_is_not_a_game() {
        let (_d, s) = tree(&["page1.jpg", "page2.jpg"]);
        match analyze_staging(&s).unwrap() {
            Analysis::NotAGame { detail } => assert!(detail.contains("jpg"), "{detail}"),
            other => panic!("verwachtte NotAGame, kreeg {other:?}"),
        }
    }

    #[test]
    fn html_game() {
        let (_d, s) = tree(&["My Game/index.html", "My Game/js/main.js"]);
        let (games, _) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].engine, Engine::Html);
        assert_eq!(games[0].unit, s.join("My Game"));
    }

    #[test]
    fn analyze_as_one_uses_w() {
        let (_d, s) = tree(&["GameA/GameA.exe", "GameB v2/GameB.exe", "patch.bin"]);
        let g = analyze_as_one(&s).unwrap();
        assert_eq!(g.unit, s);
        assert_eq!(g.root, s.join("GameA"));
        assert_eq!(g.name_source, "");
    }

    #[test]
    fn name_source_empty_when_w_is_s() {
        let (_d, s) = tree(&["G.exe"]);
        let (games, _) = games(analyze_staging(&s).unwrap());
        assert_eq!(games[0].unit, s);
        assert_eq!(games[0].root, s);
        assert_eq!(games[0].name_source, "");
    }

    #[test]
    fn units_inside_folder_with_unknown_is_unclear() {
        let (_d, s) = tree(&["Games/A/A.exe", "Games/B/B.exe", "Games/patch.bin"]);
        match analyze_staging(&s).unwrap() {
            Analysis::Unclear { games, unknown } => {
                assert_eq!(games.len(), 2);
                assert_eq!(unknown, vec![s.join("Games/patch.bin")]);
            }
            other => panic!("verwachtte Unclear, kreeg {other:?}"),
        }
    }

    #[test]
    fn units_inside_folder_with_extra_is_games() {
        let (_d, s) = tree(&["Games/A/A.exe", "Games/B/B.exe", "Games/readme.txt"]);
        let (games, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].unit, s.join("Games/A"));
        assert_eq!(extras, vec![s.join("Games/readme.txt")]);
    }

    #[test]
    fn ignorable_and_empty_siblings_do_not_block() {
        let (_d, s) = tree(&[
            "Pack/Game/Game.exe",
            "Pack/DirectX/dxsetup.dll",
            "Pack/Empty/",
        ]);
        let (games, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unit, s.join("Pack/Game"));
        assert!(extras.is_empty());
    }

    #[test]
    fn unreadable_folder_is_unclear() {
        let (_d, s) = tree(&["Pack/Game/Game.exe", "Pack/Locked/a.bin"]);
        let p = s.join("Pack");
        let mut walked = find_game_roots_detailed(&p).unwrap();
        walked.unreadable.push(p.join("Locked"));
        match analyze_walked(&s, &p, vec![], walked).unwrap() {
            Analysis::Unclear { games, unknown } => {
                assert_eq!(games.len(), 1);
                assert!(unknown.contains(&p.join("Locked")), "{unknown:?}");
            }
            other => panic!("verwachtte Unclear, kreeg {other:?}"),
        }
    }

    #[test]
    fn bijlagen_dir_is_extra_single_and_multi() {
        let (_d, s) = tree(&["Pack/Game/Game.exe", "Pack/_bijlagen/guide.pdf"]);
        let (g1, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(g1[0].unit, s.join("Pack/Game"));
        assert_eq!(extras, vec![s.join("Pack/_bijlagen")]);

        let (_d, s) = tree(&[
            "A/A.exe",
            "B/B.exe",
            "_bijlagen/guide.pdf",
            "_media/pic.png",
        ]);
        let (games, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(games.len(), 2);
        assert_eq!(extras, vec![s.join("_bijlagen"), s.join("_media")]);
    }

    #[test]
    fn attachments_dir_is_extra_too() {
        let (_d, s) = tree(&["Pack/Game/Game.exe", "Pack/_attachments/guide.pdf"]);
        let (_g, extras) = games(analyze_staging(&s).unwrap());
        assert_eq!(extras, vec![s.join("Pack/_attachments")]);
    }

    #[test]
    fn long_paths_work_via_extended() {
        let d = tempfile::tempdir().unwrap();
        let s = d.path().join("x");
        let mut deep = s.clone();
        for i in 0..5 {
            deep.push(format!("{i}{}", "w".repeat(60)));
        }
        let root = deep.join("Game");
        std::fs::create_dir_all(extended(&root)).unwrap();
        std::fs::write(extended(&root.join("Game.exe")), b"").unwrap();
        assert!(root.to_string_lossy().len() > 260);
        let s_ext = extended(&s);
        let (games, _) = games(analyze_staging(&s_ext).unwrap());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].unit, extended(&root));
    }

    #[test]
    fn classifiers() {
        assert!(is_junk("__MACOSX") && is_junk(".ds_store") && is_junk("THUMBS.DB"));
        assert!(is_junk("Desktop.ini") && !is_junk("Game.exe"));
        assert!(is_extra_file("Readme.TXT") && is_extra_file("a.webp"));
        assert!(!is_extra_file("a.exe") && !is_extra_file("noext"));
    }

    #[test]
    fn extra_dir_limits() {
        let (_d, s) = tree(&[
            "ok/a.txt",
            "ok/sub/b.pdf",
            "ok/Thumbs.db",
            "bad/a.exe",
            "deep/a/b/c/d.txt",
        ]);
        assert!(is_extra_dir(&s.join("ok")));
        assert!(!is_extra_dir(&s.join("bad")));
        assert!(!is_extra_dir(&s.join("deep")));
        let many: Vec<String> = (0..51).map(|i| format!("m/{i}.txt")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let (_d2, s2) = tree(&refs);
        assert!(!is_extra_dir(&s2.join("m")));
    }
}
