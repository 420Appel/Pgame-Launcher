use crate::model::{Engine, GameRoot};
use crate::scan::engine::detect_engine;
use crate::scan::exe::is_helper_exe;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MAX_DEPTH: usize = 6;
/// Skipped only at the top level (directly under the library).
const TOP_SKIP_DIRS: [&str; 4] = [".launcher", "inbox", "staging", "archive"];
/// Skipped at every depth (case-insensitive).
const ALWAYS_SKIP_DIRS: [&str; 7] = [
    "_attachments",
    "_bijlagen",
    "_media",
    "_commonredist",
    "redist",
    "directx",
    "__macosx",
];

/// Outcome of a scan of the library folder.
#[derive(Debug, Clone, Default)]
pub struct WalkResult {
    pub roots: Vec<GameRoot>,
    /// Subfolders that could not be read (other than "does not exist").
    pub unreadable: Vec<PathBuf>,
}

fn io_unreadable(e: &io::Error) -> bool {
    e.kind() != io::ErrorKind::NotFound
}

/// Is there an exe in `dir` that is not a helper program? Read errors (other than
/// "does not exist") are reported as unreadable, so that a known game root
/// does not silently disappear from view.
fn has_non_helper_exe(dir: &Path, unreadable: &mut Vec<PathBuf>) -> bool {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            if io_unreadable(&e) {
                unreadable.push(dir.to_path_buf());
            }
            return false;
        }
    };
    let mut found = false;
    for entry in rd {
        match entry {
            Ok(e) => {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name.ends_with(".exe") && e.path().is_file() && !is_helper_exe(&name) {
                    found = true;
                }
            }
            Err(err) => {
                if io_unreadable(&err) {
                    unreadable.push(dir.to_path_buf());
                }
            }
        }
    }
    found
}

/// Outcome of judging one directory entry.
#[derive(Debug, PartialEq, Eq)]
enum EntryClass {
    /// Not a folder, or a folder that is deliberately skipped.
    Ignore,
    /// A subfolder to examine.
    Sub(PathBuf),
    /// The parent folder could not be read reliably.
    Unreadable,
}

/// Pure judgment of an entry: `entry` is `Ok((name, is_dir))` or the error
/// from `read_dir`; `is_dir` is itself an `io::Result` (metadata can fail).
fn classify_entry(
    dir: &Path,
    depth: usize,
    entry: io::Result<(std::ffi::OsString, io::Result<bool>)>,
) -> EntryClass {
    let (name, is_dir) = match entry {
        Ok(v) => v,
        Err(e) => {
            return if io_unreadable(&e) {
                EntryClass::Unreadable
            } else {
                EntryClass::Ignore
            };
        }
    };
    match is_dir {
        Ok(false) => EntryClass::Ignore,
        Err(e) if !io_unreadable(&e) => EntryClass::Ignore,
        Err(_) => EntryClass::Unreadable,
        Ok(true) => {
            let n = name.to_string_lossy().to_lowercase();
            if ALWAYS_SKIP_DIRS.contains(&n.as_str())
                || (depth == 1 && TOP_SKIP_DIRS.contains(&n.as_str()))
            {
                EntryClass::Ignore
            } else {
                EntryClass::Sub(dir.join(name))
            }
        }
    }
}

/// Note: nothing deeper than `MAX_DEPTH` is ever indexed; a subfolder at
/// that depth is still judged as a root candidate (and read errors there
/// are reported), but it is not descended into.
fn walk(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, Engine)>, unreadable: &mut Vec<PathBuf>) {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            if io_unreadable(&e) {
                unreadable.push(dir.to_path_buf());
            }
            return;
        }
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut dir_unreadable = false;
    for entry in rd {
        let input = entry.map(|e| {
            let is_dir = fs::metadata(e.path()).map(|m| m.is_dir());
            (e.file_name(), is_dir)
        });
        match classify_entry(dir, depth, input) {
            EntryClass::Ignore => {}
            EntryClass::Sub(p) => subdirs.push(p),
            EntryClass::Unreadable => dir_unreadable = true,
        }
    }
    if dir_unreadable {
        unreadable.push(dir.to_path_buf());
    }
    subdirs.sort();
    for sub in subdirs {
        let engine = detect_engine(&sub);
        if engine != Engine::Unknown || has_non_helper_exe(&sub, unreadable) {
            out.push((sub, engine));
        } else if depth < MAX_DEPTH {
            walk(&sub, depth + 1, out, unreadable);
        }
    }
}

/// Finds all game roots under `library` (the library itself never counts).
pub fn find_game_roots(library: &Path) -> io::Result<Vec<GameRoot>> {
    find_game_roots_detailed(library).map(|r| r.roots)
}

/// Like `find_game_roots`, but also reports unreadable subfolders.
pub fn find_game_roots_detailed(library: &Path) -> io::Result<WalkResult> {
    fs::read_dir(library)?;
    let mut found = Vec::new();
    let mut unreadable = Vec::new();
    walk(library, 1, &mut found, &mut unreadable);
    let paths: Vec<PathBuf> = found.iter().map(|(p, _)| p.clone()).collect();
    let roots = found
        .into_iter()
        .map(|(path, engine)| {
            let mut best = path.clone();
            let mut cur = path.parent();
            while let Some(a) = cur {
                if a == library || !a.starts_with(library) {
                    break;
                }
                if paths.iter().filter(|p| p.starts_with(a)).count() == 1 {
                    best = a.to_path_buf();
                }
                cur = a.parent();
            }
            let name_source = best
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            GameRoot {
                path,
                engine,
                name_source,
                unit: best,
            }
        })
        .collect();
    Ok(WalkResult { roots, unreadable })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::make_tree;
    use tempfile::tempdir;

    fn names(lib: &Path) -> Vec<(String, String)> {
        let mut v: Vec<_> = find_game_roots(lib)
            .unwrap()
            .into_iter()
            .map(|r| {
                (
                    r.path.file_name().unwrap().to_string_lossy().into_owned(),
                    r.name_source,
                )
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn batch_folder() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "Batch nov/Alpha_v1/Alpha.exe",
                "Batch nov/Alpha_v1/Alpha_Data/",
                "Batch nov/Alpha_v1/UnityPlayer.dll",
                "Batch nov/Beta-0.2/Beta.exe",
            ],
        );
        assert_eq!(
            names(d.path()),
            vec![
                ("Alpha_v1".to_string(), "Alpha_v1".to_string()),
                ("Beta-0.2".to_string(), "Beta-0.2".to_string())
            ]
        );
    }

    #[test]
    fn deep_nesting() {
        let d = tempdir().unwrap();
        let s = "Satani_Kasumi_cant_Live_Without_You-v1.12";
        let g = "佐谷霞巳はあなたがいないと生きられない";
        make_tree(
            d.path(),
            &[
                &format!("{s}/RJ01034061/よくある質問/01_システムについて/a.txt"),
                &format!("{s}/RJ01034061/{g}/Game.exe"),
                &format!("{s}/RJ01034061/{g}/www/js/rpg_core.js"),
            ],
        );
        let roots = find_game_roots(d.path()).unwrap();
        assert_eq!(roots.len(), 1);
        assert!(roots[0].path.ends_with(g));
        assert_eq!(roots[0].name_source, s);
    }

    #[test]
    fn special_names() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "FarmDystopia[0.0.3]/FarmDystopia.exe",
                "FarmDystopia[0.0.3]/FarmDystopia.pck",
                "ShamelessGensokyoRoom/ふしだら幻想郷_v1.07/ふしだら幻想郷_v1.07.exe",
                "Case Files ~The Wife~/Game.exe",
            ],
        );
        assert_eq!(find_game_roots(d.path()).unwrap().len(), 3);
    }

    #[test]
    fn renpy_single_root() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "GWF/GWF.exe",
                "GWF/renpy/",
                "GWF/game/",
                "GWF/lib/py3-windows-x86_64/python.exe",
            ],
        );
        assert_eq!(find_game_roots(d.path()).unwrap().len(), 1);
    }

    #[test]
    fn no_game_and_loose_files() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["pdf-pages-to-jpg/page1.jpg", "Guide.pdf"]);
        assert!(find_game_roots(d.path()).unwrap().is_empty());
    }

    #[test]
    fn skipped_dirs() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                ".launcher/x.exe",
                "staging/a/a.exe",
                "inbox/b/b.exe",
                "archive/c/c.exe",
            ],
        );
        assert!(find_game_roots(d.path()).unwrap().is_empty());
    }

    #[test]
    fn library_root_is_never_a_game() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["Loose.exe"]);
        assert!(find_game_roots(d.path()).unwrap().is_empty());
    }

    #[test]
    fn missing_library_errs() {
        let d = tempdir().unwrap();
        assert!(find_game_roots(&d.path().join("nope")).is_err());
    }

    #[test]
    fn skip_dirs_only_at_top_level() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["inbox/b/b.exe", "archive/c/c.exe"]);
        assert!(find_game_roots(d.path()).unwrap().is_empty());
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "Batch/archive/G/G.exe",
                "Pack/inbox/H/H.exe",
                "Pack/_bijlagen/X/X.exe",
                "Pack/_attachments/Z/Z.exe",
                "Pack/_media/Y/Y.exe",
            ],
        );
        let mut n: Vec<String> = names(d.path()).into_iter().map(|x| x.0).collect();
        n.sort();
        assert_eq!(n, vec!["G", "H"]);
    }

    #[test]
    fn redist_dirs_skipped() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "Pack/_CommonRedist/DirectX/DXSETUP.exe",
                "Pack/Real/Real.exe",
            ],
        );
        let roots = find_game_roots(d.path()).unwrap();
        assert_eq!(roots.len(), 1);
        assert!(roots[0].path.ends_with(Path::new("Pack").join("Real")));
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &["__MACOSX/x/x.exe", "P/Redist/r/r.exe", "P/DirectX/d/d.exe"],
        );
        assert!(find_game_roots(d.path()).unwrap().is_empty());
    }

    #[test]
    fn unit_is_reported() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "Batch nov/Alpha_v1/Alpha.exe",
                "Batch nov/Beta-0.2/Beta.exe",
            ],
        );
        let roots = find_game_roots(d.path()).unwrap();
        let alpha = roots.iter().find(|r| r.path.ends_with("Alpha_v1")).unwrap();
        assert_eq!(alpha.unit, d.path().join("Batch nov").join("Alpha_v1"));
        let d = tempdir().unwrap();
        let s = "Satani_Kasumi_cant_Live_Without_You-v1.12";
        make_tree(d.path(), &[&format!("{s}/RJ01/Game/Game.exe")]);
        let roots = find_game_roots(d.path()).unwrap();
        assert_eq!(roots[0].unit, d.path().join(s));
        assert_eq!(roots[0].name_source, s);
    }

    #[test]
    fn helper_only_exe_is_no_root() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["Tools/oalinst.exe"]);
        assert!(find_game_roots(d.path()).unwrap().is_empty());
    }

    #[test]
    fn unreadable_dir_is_recorded() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["afile"]);
        let mut found = Vec::new();
        let mut unreadable = Vec::new();
        walk(&d.path().join("afile"), 1, &mut found, &mut unreadable);
        assert_eq!(unreadable, vec![d.path().join("afile")]);
        let mut unreadable = Vec::new();
        walk(&d.path().join("gone"), 1, &mut found, &mut unreadable);
        assert!(unreadable.is_empty(), "NotFound is geen onleesbaar");
        let r = find_game_roots_detailed(d.path()).unwrap();
        assert!(r.unreadable.is_empty());
    }

    #[test]
    fn classify_entry_error_paths() {
        use std::ffi::OsString;
        let dir = Path::new("lib");
        let e = |k| io::Error::new(k, "x");
        let ok = |n: &str, d: io::Result<bool>| Ok((OsString::from(n), d));
        assert_eq!(
            classify_entry(dir, 1, Err(e(io::ErrorKind::PermissionDenied))),
            EntryClass::Unreadable
        );
        assert_eq!(
            classify_entry(dir, 1, Err(e(io::ErrorKind::NotFound))),
            EntryClass::Ignore
        );
        assert_eq!(
            classify_entry(dir, 1, ok("G", Err(e(io::ErrorKind::TimedOut)))),
            EntryClass::Unreadable
        );
        assert_eq!(
            classify_entry(dir, 1, ok("G", Err(e(io::ErrorKind::NotFound)))),
            EntryClass::Ignore
        );
        assert_eq!(
            classify_entry(dir, 1, ok("f", Ok(false))),
            EntryClass::Ignore
        );
        assert_eq!(
            classify_entry(dir, 1, ok("G", Ok(true))),
            EntryClass::Sub(dir.join("G"))
        );
        assert_eq!(
            classify_entry(dir, 1, ok("Inbox", Ok(true))),
            EntryClass::Ignore
        );
        assert_eq!(
            classify_entry(dir, 2, ok("inbox", Ok(true))),
            EntryClass::Sub(dir.join("inbox"))
        );
    }
}
