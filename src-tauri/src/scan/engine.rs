use crate::model::Engine;
use std::fs;
use std::path::{Path, PathBuf};

/// Checks a fixed relative file path segment by segment, case-insensitively.
fn has_path(root: &Path, rel: &str) -> bool {
    let mut cur = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        let Ok(rd) = fs::read_dir(&cur) else {
            return false;
        };
        let found = rd.flatten().find(|e| {
            e.file_name().to_string_lossy().to_lowercase() == *part && (e.path().is_file() == last)
        });
        match found {
            Some(e) => cur = e.path(),
            None => return false,
        }
    }
    true
}

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Is `name` (lowercase, matched case-insensitively) in `dir` as a regular file or regular
/// folder respectively, without following a reparse point? Returns the path as it is on disk.
fn plain_entry(dir: &Path, name: &str, want_dir: bool) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        if e.file_name().to_string_lossy().to_lowercase() != name {
            return None;
        }
        let m = fs::symlink_metadata(e.path()).ok()?;
        let plain = m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0;
        (plain && m.is_dir() == want_dir).then(|| e.path())
    })
}

/// Folder with the NW.js app: `root` if `package.json` is there, otherwise `root\package.nw\` if that is
/// a folder with `package.json`; `None` otherwise. Case-insensitive, does not follow reparse points.
pub fn nw_app_dir(root: &Path) -> Option<PathBuf> {
    if plain_entry(root, "package.json", false).is_some() {
        return Some(root.to_path_buf());
    }
    let nw = plain_entry(root, "package.nw", true)?;
    plain_entry(&nw, "package.json", false).map(|_| nw)
}

/// Recognizes the engine by fixed marker paths relative to `root`.
pub fn detect_engine(root: &Path) -> Engine {
    let mut files: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(root) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if e.path().is_dir() {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
    }
    let has_file = |n: &str| files.iter().any(|f| f == n);
    let has_dir = |n: &str| dirs.iter().any(|d| d == n);
    let stems_of = |ext: &str| -> Vec<&str> {
        files
            .iter()
            .filter_map(|f| f.rsplit_once('.'))
            .filter(|(_, e)| *e == ext)
            .map(|(s, _)| s)
            .collect()
    };
    let has_ext = |ext: &str| !stems_of(ext).is_empty();
    let exe_stems = stems_of("exe");

    if has_dir("renpy") && has_dir("game") {
        return Engine::RenPy;
    }
    if has_file("unityplayer.dll") {
        return Engine::Unity;
    }
    if [
        "js/rmmz_core.js",
        "www/js/rmmz_core.js",
        "package.nw/js/rmmz_core.js",
        "package.nw/www/js/rmmz_core.js",
    ]
    .iter()
    .any(|p| has_path(root, p))
    {
        return Engine::RpgMakerMz;
    }
    if [
        "www/js/rpg_core.js",
        "js/rpg_core.js",
        "package.nw/js/rpg_core.js",
        "package.nw/www/js/rpg_core.js",
    ]
    .iter()
    .any(|p| has_path(root, p))
    {
        return Engine::RpgMakerMv;
    }
    if has_ext("rgss3a") || has_file("rgss301.dll") {
        return Engine::RpgMakerVxAce;
    }
    if stems_of("pck").iter().any(|p| exe_stems.contains(p)) {
        return Engine::Godot;
    }
    if has_ext("wolf") {
        return Engine::WolfRpg;
    }
    // AliceSoft (System 4/Rance etc.): script file `.ain` plus at least one `.afa`/`.ald` archive.
    if has_ext("ain") && (has_ext("afa") || has_ext("ald")) {
        return Engine::AliceSoft;
    }
    if has_ext("xp3") {
        return Engine::KiriKiri;
    }
    if has_dir("tyrano") {
        return Engine::TyranoScript;
    }
    if (has_file("package.json") || has_file("package.nw") || has_dir("package.nw"))
        && (has_file("nw.dll") || has_file("nw.pak") || has_file("icudtl.dat"))
    {
        return Engine::NwJs;
    }
    if has_file("index.html") {
        return Engine::Html;
    }
    Engine::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::make_tree;

    fn check(files: &[&str], expected: Engine) {
        let d = tempfile::tempdir().unwrap();
        make_tree(d.path(), files);
        assert_eq!(detect_engine(d.path()), expected, "{files:?}");
    }

    #[test]
    fn renpy() {
        check(&["renpy/", "game/", "X.exe"], Engine::RenPy);
    }
    #[test]
    fn unity() {
        check(&["Foo_Data/", "UnityPlayer.dll", "Foo.exe"], Engine::Unity);
    }
    #[test]
    fn vxace() {
        check(
            &["Game.exe", "Game.ini", "Game.rgss3a"],
            Engine::RpgMakerVxAce,
        );
    }
    #[test]
    fn mv() {
        check(&["Game.exe", "www/js/rpg_core.js"], Engine::RpgMakerMv);
    }
    #[test]
    fn mz() {
        check(&["Game.exe", "js/rmmz_core.js"], Engine::RpgMakerMz);
    }
    #[test]
    fn godot() {
        check(&["FarmDystopia.exe", "FarmDystopia.pck"], Engine::Godot);
    }
    #[test]
    fn html() {
        check(&["index.html", "assets/js/"], Engine::Html);
    }
    #[test]
    fn nwjs() {
        check(&["Game.exe", "nw.dll", "package.json"], Engine::NwJs);
    }
    #[test]
    fn wolf() {
        check(&["Game.exe", "Data.wolf"], Engine::WolfRpg);
    }
    #[test]
    fn alicesoft_detected() {
        check(
            &["Maman.exe", "Maman.ain", "MamanCG.afa"],
            Engine::AliceSoft,
        );
        check(&["Rance.exe", "Rance.AIN", "Rance.ALD"], Engine::AliceSoft);
        assert!(!crate::mtool::supported(Engine::AliceSoft));
    }
    #[test]
    fn alicesoft_needs_ain_and_archive() {
        check(&["Game.exe", "Game.ain"], Engine::Unknown);
        check(&["Game.exe", "Game.afa"], Engine::Unknown);
    }
    #[test]
    fn kirikiri() {
        check(&["Game.exe", "data.xp3"], Engine::KiriKiri);
    }
    #[test]
    fn tyrano() {
        check(&["index.html", "tyrano/"], Engine::TyranoScript);
    }
    #[test]
    fn nwjs_needs_runtime_marker() {
        check(&["Tool.exe", "package.json"], Engine::Unknown);
    }
    #[test]
    fn unity_needs_unityplayer() {
        check(&["Foo.exe", "Foo_Data/"], Engine::Unknown);
    }
    #[test]
    fn uppercase_markers() {
        check(&["Game.exe", "WWW/JS/RPG_CORE.JS"], Engine::RpgMakerMv);
        check(&["Game.exe", "JS/RMMZ_CORE.JS"], Engine::RpgMakerMz);
    }
    const NOEL: &[&str] = &[
        "Game.exe",
        "nw.dll",
        "package.nw/package.json",
        "package.nw/js/rmmz_core.js",
        "package.nw/index.html",
    ];
    const HEX: &[&str] = &[
        "Hex.exe",
        "nw.dll",
        "icudtl.dat",
        "notification_helper.exe",
        "package.nw/package.json",
        "package.nw/index.html",
    ];

    #[test]
    fn detects_packaged_mz_and_nwjs() {
        check(NOEL, Engine::RpgMakerMz);
        check(HEX, Engine::NwJs);
        check(
            &["Game.exe", "nw.dll", "package.nw/www/js/rpg_core.js"],
            Engine::RpgMakerMv,
        );
        check(
            &["Game.exe", "package.nw/js/rpg_core.js"],
            Engine::RpgMakerMv,
        );
        check(
            &["Game.exe", "PACKAGE.NW/WWW/JS/RMMZ_CORE.JS"],
            Engine::RpgMakerMz,
        );
        check(&["Tool.exe", "package.nw/"], Engine::Unknown);
        // package.nw as a zip file also counts as an NW.js app.
        check(&["Game.exe", "nw.dll", "package.nw"], Engine::NwJs);
    }

    #[test]
    fn nw_app_dir_prefers_root_package_json() {
        let d = tempfile::tempdir().unwrap();
        make_tree(d.path(), HEX);
        assert_eq!(nw_app_dir(d.path()), Some(d.path().join("package.nw")));
        let d2 = tempfile::tempdir().unwrap();
        make_tree(
            d2.path(),
            &["Game.exe", "package.json", "package.nw/package.json"],
        );
        assert_eq!(nw_app_dir(d2.path()), Some(d2.path().to_path_buf()));
        let d3 = tempfile::tempdir().unwrap();
        make_tree(d3.path(), &["Game.exe", "package.nw/"]);
        assert_eq!(nw_app_dir(d3.path()), None);
        let d4 = tempfile::tempdir().unwrap();
        make_tree(d4.path(), &["Game.exe", "PACKAGE.NW/Package.JSON"]);
        assert_eq!(nw_app_dir(d4.path()), Some(d4.path().join("PACKAGE.NW")));
    }

    #[test]
    fn packaged_pick_unchanged() {
        for (files, exe) in [(HEX, "Hex.exe"), (NOEL, "Game.exe")] {
            let d = tempfile::tempdir().unwrap();
            make_tree(d.path(), files);
            let engine = detect_engine(d.path());
            let pick = crate::scan::pick_launch_target(d.path(), engine);
            assert_eq!(
                pick.target,
                Some(crate::model::LaunchTarget::Exe(d.path().join(exe)))
            );
            assert!(pick.confident, "{exe}");
        }
    }

    #[test]
    fn unknown() {
        check(&["readme.txt"], Engine::Unknown);
    }
    #[test]
    fn case_insensitive_and_unicode() {
        check(&["RENPY/", "GAME/", "[x] ~ ゲーム.EXE"], Engine::RenPy);
    }
}
