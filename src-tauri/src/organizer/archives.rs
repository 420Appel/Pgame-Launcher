//! Recognizing and grouping archives (zip/rar/7z, including multi-part) in the source folder.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MAX_DEPTH: usize = 6;
const TOP_SKIP_DIRS: [&str; 5] = [".launcher", "inbox", "staging", "archive", "common"];

#[derive(Debug, Clone, PartialEq)]
pub struct ArchiveSet {
    pub stem: String,
    /// (path, extension chain such as `.part1.rar`), sorted by chain.
    pub parts: Vec<(PathBuf, String)>,
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// Splits a file name into (stem, extension chain); `None` if it is not an archive.
pub fn split_archive_name(file_name: &str) -> Option<(String, String)> {
    // Only ASCII suffixes are recognized, so byte indexes are also valid on `file_name`.
    let lower = file_name.to_ascii_lowercase();
    let cut = |chain_len: usize| {
        let at = file_name.len() - chain_len;
        let stem = &file_name[..at];
        (!stem.is_empty()).then(|| (stem.to_string(), file_name[at..].to_string()))
    };
    let n = lower.len();
    if lower.ends_with(".rar") {
        let base = &lower[..n - 4];
        if let Some(i) = base.rfind(".part")
            && all_digits(&base[i + 5..])
        {
            return cut(n - i);
        }
        return cut(4);
    }
    if lower.ends_with(".zip") {
        return cut(4);
    }
    if lower.ends_with(".7z") {
        return cut(3);
    }
    let b = lower.as_bytes();
    if n > 4 && b[n - 4] == b'.' && all_digits(&lower[n - 3..]) {
        let base = &lower[..n - 4];
        if base.ends_with(".7z") {
            return cut(7);
        }
        if base.ends_with(".zip") {
            return cut(8);
        }
    }
    if n > 4
        && b[n - 4] == b'.'
        && (b[n - 3] == b'z' || b[n - 3] == b'r')
        && all_digits(&lower[n - 2..])
    {
        return cut(4);
    }
    None
}

fn collect(
    dir: &Path,
    depth: usize,
    roots: &[PathBuf],
    out: &mut BTreeMap<(PathBuf, String), ArchiveSet>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let skip_top = depth == 1 && TOP_SKIP_DIRS.contains(&name.to_lowercase().as_str());
            // Only descend into batch folders: folders that contain a game unit (deeper down).
            let is_batch = roots.iter().any(|r| r != &path && r.starts_with(&path));
            if depth < MAX_DEPTH && !skip_top && is_batch {
                collect(&path, depth + 1, roots, out);
            }
        } else if let Some((stem, chain)) = split_archive_name(&name) {
            let set = out
                .entry((dir.to_path_buf(), stem.to_lowercase()))
                .or_insert_with(|| ArchiveSet {
                    stem: stem.clone(),
                    parts: Vec::new(),
                });
            set.parts.push((path, chain));
        }
    }
}

/// Finds archives directly in `source` and in batch folders (folders that contain one of `game_roots`);
/// never descends into a game root or into other folders. Depth <= 6.
pub fn find_archives(source: &Path, game_roots: &[PathBuf]) -> Vec<ArchiveSet> {
    let mut out = BTreeMap::new();
    collect(source, 1, game_roots, &mut out);
    out.into_values().map(sorted_main_first).collect()
}

fn sorted_main_first(mut s: ArchiveSet) -> ArchiveSet {
    s.parts
        .sort_by_key(|p| (!is_main_volume(&p.1), p.1.to_lowercase(), p.0.clone()));
    s
}

/// Groups only the archive files that sit directly in `dir` (no subfolders) by stem
/// (case-insensitive); in each set the main volume comes first.
pub fn group_archive_files(dir: &Path) -> io::Result<Vec<ArchiveSet>> {
    let mut by_stem: BTreeMap<String, ArchiveSet> = BTreeMap::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        if !e.file_type()?.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some((stem, chain)) = split_archive_name(&name) {
            by_stem
                .entry(stem.to_lowercase())
                .or_insert_with(|| ArchiveSet {
                    stem: stem.clone(),
                    parts: Vec::new(),
                })
                .parts
                .push((e.path(), chain));
        }
    }
    Ok(by_stem.into_values().map(sorted_main_first).collect())
}

/// The main file of a set: `.zip`, `.rar`, `.7z`, `.partN.rar` with N = 1, `.7z.001`, `.zip.001`.
/// For `.r00` sets the main volume is `.rar`, for `.z01` sets `.zip`; `.r00`/`.z01` themselves are not.
pub fn is_main_volume(chain: &str) -> bool {
    let l = chain.to_ascii_lowercase();
    if matches!(l.as_str(), ".zip" | ".rar" | ".7z" | ".7z.001" | ".zip.001") {
        return true;
    }
    l.strip_prefix(".part")
        .and_then(|r| r.strip_suffix(".rar"))
        .is_some_and(|n| all_digits(n) && n.parse::<u64>() == Ok(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::make_tree;

    #[test]
    fn splits_names() {
        let s = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(
            split_archive_name("BigGame.part1.rar"),
            s("BigGame", ".part1.rar")
        );
        assert_eq!(split_archive_name("A B.ZIP"), s("A B", ".ZIP"));
        assert_eq!(split_archive_name("x.7z"), s("x", ".7z"));
        assert_eq!(split_archive_name("x.7z.001"), s("x", ".7z.001"));
        assert_eq!(split_archive_name("x.zip.002"), s("x", ".zip.002"));
        assert_eq!(split_archive_name("x.z01"), s("x", ".z01"));
        assert_eq!(split_archive_name("x.r00"), s("x", ".r00"));
        assert_eq!(split_archive_name("x.rar"), s("x", ".rar"));
        assert_eq!(split_archive_name("a.b.zip"), s("a.b", ".zip"));
        for n in ["x.txt", "x.001", ".zip", "zip", "x.exe", "x.part1"] {
            assert_eq!(split_archive_name(n), None, "{n}");
        }
    }

    #[test]
    fn finds_and_groups() {
        let d = tempfile::tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "a.zip",
                "Big.part1.rar",
                "Big.part2.rar",
                "Batch/A_v1/a.exe",
                "Batch/A_v1.zip",
                "Game/g.exe",
                "Game/inner.zip",
                "inbox/skip.zip",
                "common/skip2.zip",
                "__MACOSX/._x.zip",
                "_CommonRedist/x.zip",
                "Misc/x.zip",
            ],
        );
        let roots = vec![d.path().join("Game"), d.path().join("Batch").join("A_v1")];
        let sets = find_archives(d.path(), &roots);
        let mut stems: Vec<_> = sets.iter().map(|s| s.stem.clone()).collect();
        stems.sort();
        assert_eq!(stems, vec!["A_v1", "Big", "a"]);
        let big = sets.iter().find(|s| s.stem == "Big").unwrap();
        assert_eq!(big.parts.len(), 2);
        assert_eq!(big.parts[0].1, ".part1.rar");
    }

    #[test]
    fn main_volume_comes_first() {
        let d = tempfile::tempdir().unwrap();
        make_tree(d.path(), &["X.z01", "X.z02", "X.zip", "Y.r00", "Y.rar"]);
        let sets = find_archives(d.path(), &[]);
        let x = sets.iter().find(|s| s.stem == "X").unwrap();
        assert_eq!(x.parts[0].1, ".zip");
        let y = sets.iter().find(|s| s.stem == "Y").unwrap();
        assert_eq!(y.parts[0].1, ".rar");
    }

    #[test]
    fn split_and_group_volumes() {
        let d = tempfile::tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "Big.7z.001",
                "Big.7z.002",
                "Z.zip",
                "Z.z01",
                "Z.z02",
                "R.rar",
                "R.r00",
                "Pack.part1.rar",
                "Pack.part2.rar",
                "notes.txt",
                "sub/Deep.zip",
            ],
        );
        let sets = group_archive_files(d.path()).unwrap();
        assert_eq!(sets.len(), 4);
        let first = |stem: &str| {
            let s = sets.iter().find(|s| s.stem == stem).unwrap();
            s.parts[0]
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(first("Big"), "Big.7z.001");
        assert_eq!(first("Z"), "Z.zip");
        assert_eq!(first("R"), "R.rar");
        assert_eq!(first("Pack"), "Pack.part1.rar");

        let d2 = tempfile::tempdir().unwrap();
        make_tree(
            d2.path(),
            &["Pack.part02.rar", "Pack.part01.rar", "pack.part03.rar"],
        );
        let sets = group_archive_files(d2.path()).unwrap();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].parts.len(), 3);
        assert_eq!(sets[0].parts[0].1, ".part01.rar");

        assert!(!is_main_volume(".part2.rar"));
        assert!(is_main_volume(".7z.001"));
        assert!(!is_main_volume(".z01"));
        assert!(!is_main_volume(".r00"));
        assert!(is_main_volume(".part01.rar"));
    }
}
