//! "Import folder": finds (recursively) all complete archive sets in a chosen folder.
//! Read-only: nothing is moved, deleted or written.

use crate::i18n::tr;
use std::collections::BTreeMap;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::watch::{is_partial_download, partial_stem_raw, volumes_contiguous};
use crate::fsops::extended;
use crate::organizer::archives::{is_main_volume, split_archive_name};

/// Maximum depth below the chosen folder (the folder itself is depth 0).
pub const MAX_DEPTH: usize = 8;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// File that is not stored locally (OneDrive online-only etc.).
const OFFLINE_ATTRS: u32 = 0x1000 | 0x40000 | 0x400000;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct FolderScan {
    /// Complete sets; the main volume comes first.
    pub sets: Vec<Vec<PathBuf>>,
    /// Names (stem) of sets with a missing part or a partial download.
    pub incomplete: Vec<String>,
    /// Folders that were skipped on purpose or because of an error (junctions, internal folders, ...).
    pub skipped_dirs: Vec<PathBuf>,
    /// Archives we cannot use: "online-only/link: name".
    pub skipped: Vec<String>,
}

/// Case-insensitive path comparison without verbatim prefix or trailing separator.
pub fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches('\\').to_string()
}

/// Is `p` at or below `base`?
pub fn is_under(p: &Path, base: &Path) -> bool {
    let (p, b) = (norm(p), norm(base));
    p == b || p.strip_prefix(&b).is_some_and(|r| r.starts_with('\\'))
}

pub fn scan_folder_for_archives(root: &Path, max_depth: usize) -> io::Result<FolderScan> {
    scan_with_skips(root, max_depth, &[])
}

/// Like [`scan_folder_for_archives`], but also skips the folders in `skip` (by path).
pub fn scan_with_skips(root: &Path, max_depth: usize, skip: &[PathBuf]) -> io::Result<FolderScan> {
    let mut out = FolderScan::default();
    let mut todo = vec![(root.to_path_buf(), 0usize)];
    let mut first = true;
    while let Some((dir, depth)) = todo.pop() {
        let entries = match std::fs::read_dir(extended(&dir)) {
            Ok(rd) => rd,
            Err(e) if first => return Err(e),
            Err(_) => {
                out.skipped_dirs.push(dir);
                continue;
            }
        };
        first = false;
        let mut files: Vec<String> = Vec::new();
        let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = dir.join(&name);
            let Ok(meta) = e.metadata() else { continue };
            let attrs = meta.file_attributes();
            if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                // We never follow junctions and symlinks.
                if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    out.skipped_dirs.push(path);
                } else if split_archive_name(&name).is_some() {
                    out.skipped.push(tr("scan.online_only", &[("name", &name)]));
                }
            } else if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                let lower = name.to_lowercase();
                if skip.iter().any(|s| is_under(&path, s)) {
                    out.skipped_dirs.push(path);
                } else if depth < max_depth {
                    subdirs.push((lower, path));
                }
            } else if attrs & OFFLINE_ATTRS != 0 && split_archive_name(&name).is_some() {
                out.skipped.push(tr("scan.online_only", &[("name", &name)]));
            } else {
                files.push(name);
            }
        }
        scan_dir_files(&dir, &files, &mut out);
        subdirs.sort();
        // Reversed on the stack, so the search order stays alphabetical.
        todo.extend(subdirs.into_iter().rev().map(|(_, p)| (p, depth + 1)));
    }
    out.incomplete.sort();
    out.incomplete.dedup();
    out.skipped.sort();
    Ok(out)
}

/// Groups the files of one folder by stem and judges each group.
fn scan_dir_files(dir: &Path, files: &[String], out: &mut FolderScan) {
    // stem (lowercase) -> (stem, parts as (path, chain))
    let mut groups: BTreeMap<String, (String, Vec<(PathBuf, String)>)> = BTreeMap::new();
    let mut downloading: BTreeMap<String, String> = BTreeMap::new();
    for name in files {
        if is_partial_download(name) {
            if let Some(stem) = partial_stem_raw(name) {
                downloading.insert(stem.to_lowercase(), stem);
            }
            continue;
        }
        if let Some((stem, chain)) = split_archive_name(name) {
            groups
                .entry(stem.to_lowercase())
                .or_insert_with(|| (stem, Vec::new()))
                .1
                .push((dir.join(name), chain));
        }
    }
    for (key, (stem, mut parts)) in groups {
        let chains: Vec<String> = parts.iter().map(|p| p.1.clone()).collect();
        if downloading.remove(&key).is_some()
            || !parts.iter().any(|p| is_main_volume(&p.1))
            || !volumes_contiguous(&chains)
        {
            out.incomplete.push(stem);
            continue;
        }
        parts.sort_by_key(|p| (!is_main_volume(&p.1), p.1.to_lowercase(), p.0.clone()));
        out.sets.push(parts.into_iter().map(|p| p.0).collect());
    }
    // A partial download without any real part also counts as incomplete.
    out.incomplete.extend(downloading.into_values());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, rel).unwrap();
    }

    fn names(scan: &FolderScan) -> Vec<Vec<String>> {
        let mut v: Vec<Vec<String>> = scan
            .sets
            .iter()
            .map(|s| {
                s.iter()
                    .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                    .collect()
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn finds_nested_sets_and_ignores_non_archives() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "a.zip",
            "sub/b.rar",
            "sub/deep/c.7z",
            "multi/M.part2.rar",
            "multi/M.part1.rar",
            "notes.txt",
            "sub/readme.md",
        ] {
            put(t.path(), f);
        }
        let scan = scan_folder_for_archives(t.path(), MAX_DEPTH).unwrap();
        assert_eq!(
            names(&scan),
            vec![
                vec!["M.part1.rar", "M.part2.rar"],
                vec!["a.zip"],
                vec!["b.rar"],
                vec!["c.7z"],
            ]
        );
        assert!(scan.incomplete.is_empty());
    }

    #[test]
    fn gaps_and_partial_downloads_are_incomplete() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "gap/G.part1.rar",
            "gap/G.part3.rar",
            "dl/D.zip",
            "dl/D.zip.crdownload",
            "dl/E.part2.rar.crdownload",
            "nomain/N.part2.rar",
            "ok/O.zip",
        ] {
            put(t.path(), f);
        }
        let scan = scan_folder_for_archives(t.path(), MAX_DEPTH).unwrap();
        assert_eq!(names(&scan), vec![vec!["O.zip"]]);
        assert_eq!(scan.incomplete, vec!["D", "E", "G", "N"]);
    }

    #[test]
    fn same_stem_in_different_folders_is_not_mixed() {
        let t = tempfile::tempdir().unwrap();
        for f in ["x/A.part1.rar", "y/A.part2.rar"] {
            put(t.path(), f);
        }
        let scan = scan_folder_for_archives(t.path(), MAX_DEPTH).unwrap();
        // x has part 1 (complete); y has only part 2 (no main volume): not merged.
        assert_eq!(names(&scan), vec![vec!["A.part1.rar"]]);
        assert_eq!(scan.incomplete, vec!["A"]);
    }

    #[test]
    fn depth_is_limited() {
        let t = tempfile::tempdir().unwrap();
        put(t.path(), "1/2/3/4/5/6/7/8/in.zip");
        put(t.path(), "1/2/3/4/5/6/7/8/9/out.zip");
        let scan = scan_folder_for_archives(t.path(), 8).unwrap();
        assert_eq!(names(&scan), vec![vec!["in.zip"]]);
    }

    #[test]
    fn internal_and_library_dirs_are_skipped() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            ".launcher/x.zip",
            "staging/y.zip",
            "deep/Staging/y.zip",
            "common/z.zip",
            "archive/a.zip",
            "inbox/i.zip",
            "other/o.zip",
        ] {
            put(t.path(), f);
        }
        let skip: Vec<PathBuf> = ["common", "archive", "inbox", "staging", ".launcher"]
            .iter()
            .map(|d| t.path().join(d))
            .collect();
        let scan = scan_with_skips(t.path(), MAX_DEPTH, &skip).unwrap();
        // Only the library's own folders are skipped; "deep/Staging" is just a folder.
        assert_eq!(names(&scan), vec![vec!["o.zip"], vec!["y.zip"]]);
        assert_eq!(scan.skipped_dirs.len(), 5);
        // Without a library nothing is special.
        let plain = scan_folder_for_archives(t.path(), MAX_DEPTH).unwrap();
        assert_eq!(plain.sets.len(), 7);
    }

    #[test]
    fn junctions_are_not_followed() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        put(&real, "r.zip");
        let scan_root = t.path().join("scan");
        put(&scan_root, "s.zip");
        let link = scan_root.join("link");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            eprintln!("mklink /J niet toegestaan; test overgeslagen");
            return;
        }
        let scan = scan_folder_for_archives(&scan_root, MAX_DEPTH).unwrap();
        assert_eq!(names(&scan), vec![vec!["s.zip"]]);
        assert_eq!(scan.skipped_dirs, vec![link.clone()]);
        assert!(real.join("r.zip").exists());
    }

    #[test]
    fn unreadable_root_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        assert!(scan_folder_for_archives(&t.path().join("nope"), MAX_DEPTH).is_err());
    }

    #[test]
    fn is_under_is_case_and_boundary_aware() {
        assert!(is_under(
            Path::new(r"C:\Lib\Common\x"),
            Path::new(r"c:\lib\common")
        ));
        assert!(is_under(
            Path::new(r"C:\Lib\Common"),
            Path::new(r"c:\lib\common\")
        ));
        assert!(!is_under(
            Path::new(r"C:\Lib\Commonx"),
            Path::new(r"c:\lib\common")
        ));
    }
}
