//! Safely copy saves of an old version to staging (never overwrite, never move).

use crate::fsops::{copy_new_file, extended};
use crate::i18n::tr;
use crate::model::Engine;
use crate::saves::is_reparse;
use crate::saves::resolve::{InGameSpec, generic_in_game_dirs, in_game_specs};
use serde::Serialize;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesReport {
    pub copied: Vec<PathBuf>,
    pub skipped_existing: Vec<PathBuf>,
    pub note: Option<String>,
}

/// IO error halfway through copying; `partial` holds what has already been copied.
#[derive(Debug)]
pub struct SavesError {
    pub partial: SavesReport,
    pub error: io::Error,
}

impl fmt::Display for SavesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({} bestanden al gekopieerd)",
            self.error,
            self.partial.copied.len()
        )
    }
}

impl std::error::Error for SavesError {}

fn add_note(report: &mut SavesReport, note: String) {
    report.note = Some(match report.note.take() {
        Some(old) => format!("{old}; {note}"),
        None => note,
    });
}

fn copy_one(
    old_root: &Path,
    new_root: &Path,
    src_rel: &Path,
    dest_rel: &Path,
    report: &mut SavesReport,
) -> io::Result<()> {
    let dest = new_root.join(dest_rel);
    if spec_is_link(new_root, dest_rel) {
        return Err(io::Error::other(tr(
            "isaves.target_link",
            &[("path", &dest_rel.display().to_string())],
        )));
    }
    if fs::symlink_metadata(extended(&dest)).is_ok() {
        report.skipped_existing.push(dest_rel.to_path_buf());
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(extended(parent))?;
    }
    match copy_new_file(&old_root.join(src_rel), &dest) {
        Ok(()) => report.copied.push(dest_rel.to_path_buf()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            report.skipped_existing.push(dest_rel.to_path_buf())
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

fn walk_files(old_root: &Path, rel_dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let rd = match fs::read_dir(extended(&old_root.join(rel_dir))) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for e in rd {
        let e = e?;
        let rel = rel_dir.join(e.file_name());
        if is_reparse(&old_root.join(&rel)) {
            continue;
        }
        let ft = e.file_type()?;
        if ft.is_dir() {
            walk_files(old_root, &rel, out)?;
        } else if ft.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

fn walk_top(root: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let rd = match fs::read_dir(extended(root)) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for e in rd {
        let e = e?;
        let ft = e.file_type()?;
        if ft.is_file() && !ft.is_symlink() {
            out.push(PathBuf::from(e.file_name()));
        }
    }
    Ok(())
}

/// A spec is a link if the folder itself or an intermediate segment is a reparse point.
fn spec_is_link(root: &Path, rel: &Path) -> bool {
    let mut cur = root.to_path_buf();
    rel.components().any(|c| {
        cur.push(c);
        is_reparse(&cur)
    })
}

fn spec_files(old_root: &Path, spec: &InGameSpec) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    match spec {
        InGameSpec::Dir(p) => walk_files(old_root, p, &mut files)?,
        InGameSpec::TopFiles { prefix, ext } => {
            let mut top = Vec::new();
            walk_top(old_root, &mut top)?;
            files.extend(top.into_iter().filter(|rel| {
                let n = rel.to_string_lossy().to_lowercase();
                n.starts_with(prefix.as_str()) && n.ends_with(ext.as_str())
            }));
        }
    }
    files.sort();
    Ok(files)
}

/// Copies saves from `old_root` to `new_root`. Writes only under `new_root`.
pub fn copy_saves(
    old_root: &Path,
    old_engine: Engine,
    new_root: &Path,
    new_engine: Engine,
) -> Result<SavesReport, SavesError> {
    let mut report = SavesReport::default();
    if old_engine != new_engine {
        report.note = Some(tr(
            "isaves.other_engine",
            &[
                ("old", &format!("{old_engine:?}")),
                ("new", &format!("{new_engine:?}")),
            ],
        ));
        return Ok(report);
    }
    let old_specs = in_game_specs(old_root, old_engine);
    let new_specs = in_game_specs(new_root, new_engine);
    if old_specs.is_empty() {
        report.note = Some(tr("isaves.outside_game_folder", &[]));
    } else {
        // The same engine always yields the same number of specs of the same kind (see `in_game_specs`).
        for (o, n) in old_specs.iter().zip(&new_specs) {
            if let Err(error) = copy_pair(old_root, new_root, o, n, &mut report) {
                return Err(SavesError {
                    partial: report,
                    error,
                });
            }
        }
    }
    // Possible save folders we do not take along automatically (D15: do not copy generic folders).
    let spec_dirs: Vec<String> = old_specs
        .iter()
        .filter_map(|s| match s {
            InGameSpec::Dir(p) => Some(p.to_string_lossy().to_lowercase()),
            InGameSpec::TopFiles { .. } => None,
        })
        .collect();
    for d in generic_in_game_dirs(old_root) {
        let rel = d.strip_prefix(old_root).unwrap_or(&d).to_path_buf();
        if !spec_dirs.contains(&rel.to_string_lossy().to_lowercase()) {
            add_note(
                &mut report,
                tr(
                    "isaves.possible_save_dir",
                    &[("path", &rel.display().to_string())],
                ),
            );
        }
    }
    Ok(report)
}

fn copy_pair(
    old_root: &Path,
    new_root: &Path,
    o: &InGameSpec,
    n: &InGameSpec,
    report: &mut SavesReport,
) -> io::Result<()> {
    let dest_of = |src_rel: &Path| -> Option<PathBuf> {
        match (o, n) {
            (InGameSpec::Dir(op), InGameSpec::Dir(np)) => {
                src_rel.strip_prefix(op).ok().map(|r| np.join(r))
            }
            (InGameSpec::TopFiles { .. }, InGameSpec::TopFiles { .. }) => {
                Some(src_rel.to_path_buf())
            }
            _ => None,
        }
    };
    if let InGameSpec::Dir(p) = o
        && spec_is_link(old_root, p)
    {
        add_note(report, tr("isaves.link_not_copied", &[]));
        return Ok(());
    }
    for rel in spec_files(old_root, o)? {
        if let Some(dest) = dest_of(&rel) {
            copy_one(old_root, new_root, &rel, &dest, report)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    type Snap = Vec<(PathBuf, Vec<u8>, std::time::SystemTime)>;

    fn w(root: &Path, rel: &str, c: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, c).unwrap();
    }

    fn snapshot(root: &Path) -> Snap {
        fn walk(d: &Path, out: &mut Snap) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    let m = fs::metadata(&p).unwrap().modified().unwrap();
                    out.push((p.clone(), fs::read(&p).unwrap(), m));
                }
            }
        }
        let mut v = Vec::new();
        walk(root, &mut v);
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    fn renpy_setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        w(&o, "game/saves/1-1-LT1.save", "oud1");
        w(&o, "game/saves/2-1-LT1.save", "oud2");
        w(&o, "game/saves/sub/x.save", "x");
        w(&n, "game/saves/1-1-LT1.save", "nieuw");
        (t, o, n)
    }

    #[test]
    fn saves_renpy_copied() {
        let (_t, o, n) = renpy_setup();
        let mut r = copy_saves(&o, Engine::RenPy, &n, Engine::RenPy).unwrap();
        r.copied.sort();
        assert_eq!(
            r.copied,
            vec![
                PathBuf::from("game\\saves\\2-1-LT1.save"),
                PathBuf::from("game\\saves\\sub\\x.save")
            ]
        );
        assert_eq!(
            r.skipped_existing,
            vec![PathBuf::from("game\\saves\\1-1-LT1.save")]
        );
        assert_eq!(
            fs::read_to_string(n.join("game/saves/sub/x.save")).unwrap(),
            "x"
        );
    }

    #[test]
    fn saves_copy_never_overwrites() {
        let (_t, o, n) = renpy_setup();
        let before = snapshot(&o);
        copy_saves(&o, Engine::RenPy, &n, Engine::RenPy).unwrap();
        assert_eq!(
            fs::read_to_string(n.join("game/saves/1-1-LT1.save")).unwrap(),
            "nieuw"
        );
        assert_eq!(snapshot(&o), before);
    }

    #[test]
    fn saves_vxace_top_files() {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        w(&o, "Save01.rvdata2", "a");
        w(&o, "save02.RVDATA2", "b");
        w(&o, "Data/Save03.rvdata2", "c");
        fs::create_dir_all(&n).unwrap();
        let mut r = copy_saves(&o, Engine::RpgMakerVxAce, &n, Engine::RpgMakerVxAce).unwrap();
        r.copied.sort();
        assert_eq!(
            r.copied,
            vec![
                PathBuf::from("Save01.rvdata2"),
                PathBuf::from("save02.RVDATA2")
            ]
        );
        assert!(!n.join("Data").exists());
    }

    #[test]
    fn saves_mv_and_mz_and_wolf() {
        for (e, rel) in [
            (Engine::RpgMakerMv, "www/save/file1.rpgsave"),
            (Engine::RpgMakerMz, "save/file1.rmmzsave"),
            (Engine::WolfRpg, "Save/SaveData01.sav"),
        ] {
            let t = tempdir().unwrap();
            let (o, n) = (t.path().join("old"), t.path().join("new"));
            w(&o, rel, "s");
            fs::create_dir_all(&n).unwrap();
            let r = copy_saves(&o, e, &n, e).unwrap();
            assert_eq!(r.copied.len(), 1, "{e:?}");
            assert_eq!(fs::read_to_string(n.join(rel)).unwrap(), "s");
        }
    }

    #[test]
    fn saves_unity_note() {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        fs::create_dir_all(&o).unwrap();
        fs::create_dir_all(&n).unwrap();
        let r = copy_saves(&o, Engine::Unity, &n, Engine::Unity).unwrap();
        assert!(r.copied.is_empty());
        assert!(r.note.unwrap().contains("buiten de gamemap"));
        let r = copy_saves(&o, Engine::RenPy, &n, Engine::Unity).unwrap();
        assert!(r.note.unwrap().contains("Andere engine"));
    }

    #[test]
    fn saves_copy_packaged_mz() {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        w(&o, "save/file1.rmmzsave", "s");
        w(
            &n,
            "package.nw/package.json",
            "{\"name\":\"rmmz-game\",\"main\":\"index.html\"}",
        );
        let r = copy_saves(&o, Engine::RpgMakerMz, &n, Engine::RpgMakerMz).unwrap();
        assert_eq!(
            r.copied,
            vec![PathBuf::from("package.nw\\save\\file1.rmmzsave")]
        );
        assert_eq!(
            fs::read_to_string(n.join("package.nw/save/file1.rmmzsave")).unwrap(),
            "s"
        );
    }

    #[test]
    fn saves_junction_start_dir_not_copied() {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        let target = t.path().join("elsewhere");
        w(&target, "1-1.save", "x");
        fs::create_dir_all(o.join("game")).unwrap();
        fs::create_dir_all(&n).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(o.join("game").join("saves"))
            .arg(&target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("mklink /J niet beschikbaar; test overgeslagen");
            return;
        }
        let r = copy_saves(&o, Engine::RenPy, &n, Engine::RenPy).unwrap();
        assert!(r.copied.is_empty());
        assert!(r.note.unwrap().contains("koppeling"));
        assert!(!n.join("game").exists());
    }

    #[test]
    fn saves_partial_report_on_error() {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        w(&o, "game/saves/a.save", "a");
        w(&o, "game/saves/sub/x.save", "x");
        w(&n, "game/saves/sub", "ik ben een bestand");
        let e = copy_saves(&o, Engine::RenPy, &n, Engine::RenPy).unwrap_err();
        assert_eq!(e.partial.copied.len(), 1);
        assert!(e.to_string().contains("1 bestanden al gekopieerd"));
    }

    #[test]
    fn saves_layout_mismatch_and_generic_note() {
        let t = tempdir().unwrap();
        let (o, n) = (t.path().join("old"), t.path().join("new"));
        w(&o, "Data/Save/x.sav", "x");
        fs::create_dir_all(&n).unwrap();
        let r = copy_saves(&o, Engine::Unknown, &n, Engine::Unknown).unwrap();
        assert!(r.copied.is_empty());
        let note = r.note.unwrap();
        assert!(note.contains("Mogelijke savemap Data\\Save"), "{note}");
    }
}
