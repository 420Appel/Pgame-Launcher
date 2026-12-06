//! Phase 3: importing archives from the inbox.

use std::path::{Path, PathBuf};

pub mod archive_clean;
pub mod folder_scan;
pub mod matching;
pub mod passwords;
pub mod pipeline;
pub mod place;
pub mod queue;
pub mod saves;
pub mod staging;
pub mod unpeel;
pub mod watch;

/// `<lib>\.launcher\import`
pub fn import_dir(lib: &Path) -> PathBuf {
    lib.join(".launcher").join("import")
}

/// Flag file: is importing explicitly enabled for this library? Off by default.
fn enabled_flag(lib: &Path) -> PathBuf {
    import_dir(lib).join("enabled")
}

/// Is importing enabled for this library (does the flag file exist)?
pub fn import_enabled(lib: &Path) -> bool {
    std::fs::metadata(crate::fsops::extended(&enabled_flag(lib))).is_ok_and(|m| m.is_file())
}

/// Turns importing on or off for this library. Off = flag file removed (only our own flag).
pub fn set_import_enabled(lib: &Path, on: bool) -> std::io::Result<()> {
    let flag = enabled_flag(lib);
    if on {
        std::fs::create_dir_all(crate::fsops::extended(&import_dir(lib)))?;
        std::fs::write(crate::fsops::extended(&flag), b"1")
    } else {
        match std::fs::remove_file(crate::fsops::extended(&flag)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

/// `<lib>\staging`
pub fn staging_root(lib: &Path) -> PathBuf {
    lib.join("staging")
}

/// Exactly the format of `journal::new_run_id`: 20 characters, only `[0-9a-f-]`.
pub fn valid_job_id(id: &str) -> bool {
    id.len() == 20
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_job_id_format() {
        assert!(valid_job_id("20261130-142501-7f3a"));
        assert!(!valid_job_id("..\\x"));
        assert!(!valid_job_id("a/b"));
        assert!(!valid_job_id(""));
        assert!(!valid_job_id("20261130-142501-7f3a0"));
        assert!(!valid_job_id("20261130-142501-7F3A"));
    }

    #[test]
    fn enabled_flag_defaults_off_and_round_trips() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path();
        assert!(!import_enabled(lib));
        // Turning off something that was never on creates nothing.
        set_import_enabled(lib, false).unwrap();
        assert!(!import_dir(lib).exists());
        set_import_enabled(lib, true).unwrap();
        assert!(import_enabled(lib));
        set_import_enabled(lib, false).unwrap();
        assert!(!import_enabled(lib));
        // The flag belongs to one library.
        let other = tempfile::tempdir().unwrap();
        set_import_enabled(lib, true).unwrap();
        assert!(!import_enabled(other.path()));
    }

    #[test]
    fn dirs() {
        let l = Path::new("C:\\lib");
        assert_eq!(import_dir(l), l.join(".launcher").join("import"));
        assert_eq!(staging_root(l), l.join("staging"));
    }
}
