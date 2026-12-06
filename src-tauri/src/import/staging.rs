//! Staging management: deletion is allowed only for `<lib>\staging\<valid job id>`.

use std::collections::HashSet;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

use super::queue::Queue;
use super::{staging_root, valid_job_id};
use crate::fsops::extended;

/// Marker in `staging\<id>` (next to `x`): the extraction fully succeeded. Staging is only
/// reused if this marker exists.
pub const EXTRACT_OK: &str = ".extract-ok";

/// `<lib>\staging\<id>`; `None` for an invalid id.
pub fn staging_dir(lib: &Path, job_id: &str) -> Option<PathBuf> {
    valid_job_id(job_id).then(|| staging_root(lib).join(job_id))
}

/// Deletes the staging folder of one own job. A missing folder is not an error.
pub fn remove_staging(lib: &Path, job_id: &str) -> io::Result<()> {
    let dir = staging_dir(lib, job_id).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            crate::i18n::tr("staging.invalid_id", &[]),
        )
    })?;
    // Never through a junction/symlink: the staging root and the job folder itself must be real.
    for p in [staging_root(lib), dir.clone()] {
        match std::fs::symlink_metadata(extended(&p)) {
            Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    crate::i18n::tr("staging.is_link", &[]),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    match std::fs::remove_dir_all(extended(&dir)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Folders in `staging\` that belong to no job; only report, never delete.
pub fn unknown_staging_dirs(lib: &Path, q: &Queue) -> Vec<PathBuf> {
    let known: HashSet<&str> = q.jobs.iter().map(|j| j.id.as_str()).collect();
    let Ok(rd) = std::fs::read_dir(staging_root(lib)) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter(|e| !known.contains(e.file_name().to_string_lossy().as_ref()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::queue::{JobState, Queue, recover_transient, test_job};
    use std::fs;

    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[test]
    fn junction_inside_staging_is_not_followed() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        let id = "20261130-142501-7f3a";
        let dir = lib.join("staging").join(id);
        fs::create_dir_all(&dir).unwrap();
        let target = t.path().join("doel");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), "k").unwrap();
        if !junction(&dir.join("link"), &target) {
            eprintln!("junction niet aan te maken, test overgeslagen");
            return;
        }
        remove_staging(&lib, id).unwrap();
        assert!(target.join("keep.txt").exists());
        assert!(!dir.exists());
    }

    #[test]
    fn staging_root_junction_refused() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(&lib).unwrap();
        let target = t.path().join("elders");
        let id = "20261130-142501-7f3a";
        fs::create_dir_all(target.join(id)).unwrap();
        fs::write(target.join(id).join("keep.txt"), "k").unwrap();
        if !junction(&lib.join("staging"), &target) {
            return;
        }
        assert!(remove_staging(&lib, id).is_err());
        assert!(target.join(id).join("keep.txt").exists());
    }

    #[test]
    fn staging_cleanup_only_own_ids() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path();
        let id = "20261130-142501-7f3a";
        let own = lib.join("staging").join(id).join("x");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("a.txt"), "a").unwrap();
        let foreign = lib.join("staging").join("vreemd");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("b.txt"), "b").unwrap();
        fs::create_dir_all(lib.join("common")).unwrap();
        fs::write(lib.join("common").join("keep.txt"), "k").unwrap();

        let mut q = Queue {
            schema: 1,
            jobs: vec![test_job(id, JobState::Extracting)],
        };
        let w = recover_transient(lib, &mut q, 100);
        assert!(!lib.join("staging").join(id).exists());
        assert!(foreign.join("b.txt").exists());
        assert!(w.iter().any(|m| m.contains("vreemd")));

        let err = remove_staging(lib, "..\\common").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(lib.join("common").join("keep.txt").exists());
        assert!(staging_dir(lib, "a/b").is_none());
        assert!(remove_staging(lib, id).is_ok());
    }
}
