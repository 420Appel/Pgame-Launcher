//! Safe file operations (Windows): moving without ever overwriting or copying.

use std::ffi::OsString;
use std::fs;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetVolumePathNameW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    MoveFileExW,
};

/// Makes the path absolute and adds `\\?\` (or `\\?\UNC\`) so paths > 260 characters work.
/// Idempotent: a path that already has a verbatim prefix stays unchanged.
///
/// An absolute, already clean path (no `/`, `.`, `..` or empty segments) gets the prefix directly,
/// without `GetFullPathNameW`: that would cut off trailing dots/spaces in folder names (`Game.`,
/// `Foo `) and so point at a different folder. Only other paths are normalized; if that fails, the
/// path comes back unchanged (without prefix).
pub fn extended(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    if raw.starts_with(r"\\?\") || raw.starts_with(r"\\.\") {
        return p.to_path_buf();
    }
    let abs;
    let fixed = raw.replace('/', r"\");
    let s: &str = if p.is_absolute() && is_clean(&fixed) {
        &fixed
    } else {
        match std::path::absolute(p) {
            Ok(a) => {
                abs = a.to_string_lossy().into_owned();
                if abs.starts_with(r"\\?\") || abs.starts_with(r"\\.\") {
                    return PathBuf::from(abs);
                }
                &abs
            }
            Err(_) => return p.to_path_buf(),
        }
    };
    match s.strip_prefix(r"\\") {
        Some(rest) => PathBuf::from(format!(r"\\?\UNC\{rest}")),
        None => PathBuf::from(format!(r"\\?\{s}")),
    }
}

fn is_clean(s: &str) -> bool {
    if s.contains('/') {
        return false;
    }
    let body = s.strip_prefix(r"\\").unwrap_or(s);
    body.split('\\')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Renames/moves without replacing and without a copy: fails if `to` exists (`AlreadyExists`) or is
/// on a different disk (OS error 17).
pub fn safe_rename(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (wide(&extended(from)), wide(&extended(to)));
    // SAFETY: both buffers are nul-terminated UTF-16 and live until after the call.
    let ok = unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Volume root of a path; for not-yet-existing paths the nearest existing ancestor is used.
pub fn volume_of(p: &Path) -> io::Result<PathBuf> {
    let mut cur = extended(p);
    while fs::symlink_metadata(&cur).is_err() {
        match cur.parent() {
            Some(parent) => cur = parent.to_path_buf(),
            None => break,
        }
    }
    let src = wide(&cur);
    let mut buf = vec![0u16; 1024];
    // SAFETY: `src` is nul-terminated, `buf` has the given length.
    let ok = unsafe { GetVolumePathNameW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// Free space (bytes, taking quotas into account) on the volume of `p`; also works for
/// not-yet-existing paths.
pub fn free_space(p: &Path) -> io::Result<u64> {
    let root = wide(&volume_of(p)?);
    let mut avail = 0u64;
    // SAFETY: `root` is nul-terminated UTF-16; `avail` is a valid out-pointer, the rest may be
    // null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            root.as_ptr(),
            &mut avail,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(avail)
    }
}

/// Copies a file to a new target, never over an existing file: if `to` exists, `AlreadyExists`
/// without writing anything. Writes to `<to>.pgl-tmp` first, `sync_all`, then `safe_rename`; on an
/// error the own tmp is cleaned up. The parent of `to` must exist.
pub fn copy_new_file(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(extended(to)).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            crate::i18n::tr("fs.target_exists", &[]),
        ));
    }
    let mut name = to
        .file_name()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::i18n::tr("fs.no_file_name", &[]),
            )
        })?
        .to_os_string();
    name.push(".pgl-tmp");
    let tmp = to.with_file_name(name);
    let result = (|| {
        fs::copy(extended(from), extended(&tmp))?;
        OpenOptions::new()
            .write(true)
            .open(extended(&tmp))?
            .sync_all()?;
        safe_rename(&tmp, to)
    })();
    if result.is_err() {
        // Only clean up our own tmp (allowed deletion).
        let _ = fs::remove_file(extended(&tmp));
    }
    result
}

pub fn same_volume(a: &Path, b: &Path) -> io::Result<bool> {
    let key = |p: &Path| volume_of(p).map(|v| v.to_string_lossy().to_lowercase());
    Ok(key(a)? == key(b)?)
}

/// Atomic writing of own metadata (never for game data): `<name>.tmp` + `sync_all` + replace.
pub fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    write_atomic_bytes(path, contents.as_bytes())
}

/// Like `write_atomic`, for binary content (downloaded images).
pub fn write_atomic_bytes(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::i18n::tr("fs.no_file_name", &[]),
            )
        })?
        .to_os_string();
    name.push(".tmp");
    // Unique own tmp name in the same folder; an existing file is never touched.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut tmp_name = OsString::from(".");
    tmp_name.push(&name);
    let mut attempts = 0u32;
    let (mut file, tmp) = loop {
        attempts += 1;
        if attempts > 100 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                crate::i18n::tr("fs.no_unique_tmp", &[]),
            ));
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let mut n = tmp_name.clone();
        n.push(format!(
            ".{}-{:x}{:x}.tmp",
            std::process::id(),
            nanos,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let candidate = path.with_file_name(n);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(extended(&candidate))
        {
            Ok(f) => break (f, candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(contents)?;
        file.sync_all()?;
        // Close the handle before renaming (otherwise renaming may be refused on some Windows
        // versions).
        drop(file);
        let (t, d) = (wide(&extended(&tmp)), wide(&extended(path)));
        // SAFETY: nul-terminated UTF-16 buffers that outlive the call.
        retry_transient(REPLACE_TRIES, REPLACE_DELAY, || {
            let ok = unsafe {
                MoveFileExW(
                    t.as_ptr(),
                    d.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        })
    })();
    if result.is_err() {
        // Only clean up the tmp file we created ourselves (allowed deletion).
        let _ = fs::remove_file(extended(&tmp));
    }
    result
}

/// Number of attempts and wait time for replacing a file that is briefly locked.
const REPLACE_TRIES: u32 = 5;
const REPLACE_DELAY: std::time::Duration = std::time::Duration::from_millis(30);

/// Transient errors when replacing: access denied (5) or a sharing violation (32), e.g. caused by a
/// virus scanner or a concurrent reader.
fn is_transient_replace_error(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5) | Some(32))
}

/// Runs `op` at most `tries` times and waits between attempts, but only on a transient error; every
/// other error returns immediately.
fn retry_transient(
    tries: u32,
    delay: std::time::Duration,
    mut op: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match op() {
            Err(e) if attempt < tries && is_transient_replace_error(&e) => {
                attempt += 1;
                std::thread::sleep(delay);
            }
            r => return r,
        }
    }
}

fn norm(c: Component) -> String {
    c.as_os_str().to_string_lossy().to_lowercase()
}

/// Absolute, without `.`/`..`/`/`, without verbatim prefix (`\\?\C:\x` → `C:\x`, `\\?\UNC\s\x` →
/// `\\s\x`).
///
/// Like `extended`, `GetFullPathNameW` is only used for paths that are not absolute and clean, so
/// `Game.` and `Game` do not coincide.
fn normalize(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    let s: String = if raw.starts_with(r"\\?\") {
        raw.into_owned()
    } else {
        let fixed = raw.replace('/', r"\");
        if p.is_absolute() && is_clean(&fixed) {
            fixed
        } else {
            std::path::absolute(p)
                .map(|a| a.to_string_lossy().into_owned())
                .unwrap_or(fixed)
        }
    };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        PathBuf::from(s)
    }
}

/// Component-wise, case-insensitive, after normalizing both sides; `is_within(x, x)` is `true`.
pub fn is_within(child: &Path, parent: &Path) -> bool {
    let (child, parent) = (normalize(child), normalize(parent));
    let mut c = child.components();
    for p in parent.components() {
        match c.next() {
            Some(x) if norm(x) == norm(p) => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn retry_transient_retries_only_access_denied_and_sharing_violation() {
        let d = std::time::Duration::from_millis(1);
        // Access denied twice, then success.
        let mut n = 0;
        let r = retry_transient(5, d, || {
            n += 1;
            if n < 3 {
                Err(io::Error::from_raw_os_error(5))
            } else {
                Ok(())
            }
        });
        assert!(r.is_ok());
        assert_eq!(n, 3);
        // A sharing violation counts too.
        let mut n = 0;
        let r = retry_transient(5, d, || {
            n += 1;
            if n < 2 {
                Err(io::Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        });
        assert!(r.is_ok() && n == 2);
        // Always denied: exactly `tries` attempts, then the error.
        let mut n = 0;
        let r = retry_transient(5, d, || {
            n += 1;
            Err(io::Error::from_raw_os_error(5))
        });
        assert_eq!(r.unwrap_err().raw_os_error(), Some(5));
        assert_eq!(n, 5);
        // A different error: return immediately.
        let mut n = 0;
        let r = retry_transient(5, d, || {
            n += 1;
            Err(io::Error::from_raw_os_error(2))
        });
        assert_eq!(r.unwrap_err().raw_os_error(), Some(2));
        assert_eq!(n, 1);
    }

    #[test]
    fn rename_special_names() {
        let t = tempfile::tempdir().unwrap();
        for name in ["FarmDystopia[0.0.3]", "ふしだら幻想郷_v1.07"] {
            let from = t.path().join(name);
            fs::create_dir(&from).unwrap();
            fs::write(from.join("save.dat"), "data").unwrap();
            let to_parent = t.path().join("common").join("game");
            fs::create_dir_all(&to_parent).unwrap();
            let to = to_parent.join("0.0.3");
            safe_rename(&from, &to).unwrap();
            assert!(!from.exists());
            assert_eq!(fs::read_to_string(to.join("save.dat")).unwrap(), "data");
            fs::remove_dir_all(t.path().join("common")).unwrap();
        }
    }

    #[test]
    fn refuses_existing_file() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a.zip"), t.path().join("b.zip"));
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();
        let e = safe_rename(&a, &b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&a).unwrap(), "A");
        assert_eq!(fs::read_to_string(&b).unwrap(), "B");
    }

    #[test]
    fn refuses_existing_dir() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        for (d, c) in [(&a, "A"), (&b, "B")] {
            fs::create_dir(d).unwrap();
            fs::write(d.join("f.txt"), c).unwrap();
        }
        assert!(safe_rename(&a, &b).is_err());
        assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "A");
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "B");
    }

    #[test]
    fn long_path() {
        let t = tempfile::tempdir().unwrap();
        let mut p = t.path().to_path_buf();
        while p.to_string_lossy().len() < 320 {
            p.push("diepe_map_met_lange_naam");
        }
        let src = p.join("src");
        fs::create_dir_all(extended(&src)).unwrap();
        fs::write(extended(&src.join("f.txt")), "x").unwrap();
        let dst = p.join("dst");
        safe_rename(&src, &dst).unwrap();
        assert_eq!(
            fs::read_to_string(extended(&dst.join("f.txt"))).unwrap(),
            "x"
        );
        assert!(!extended(&src).exists());
    }

    #[test]
    fn extended_is_idempotent_and_handles_unc() {
        let e = extended(Path::new(r"C:\a\b"));
        assert_eq!(e, PathBuf::from(r"\\?\C:\a\b"));
        assert_eq!(extended(&e), e);
        assert_eq!(
            extended(Path::new(r"\\server\share\x")),
            PathBuf::from(r"\\?\UNC\server\share\x")
        );
        assert_eq!(
            extended(Path::new(r"\\?\UNC\server\share\x")),
            PathBuf::from(r"\\?\UNC\server\share\x")
        );
    }

    #[test]
    fn same_volume_in_tempdir() {
        let t = tempfile::tempdir().unwrap();
        let other = t.path().join("niet").join("bestaand");
        assert!(same_volume(t.path(), &other).unwrap());
        assert_eq!(volume_of(&other).unwrap(), volume_of(t.path()).unwrap());
    }

    #[test]
    fn write_atomic_replaces() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("game.json");
        write_atomic(&f, "een").unwrap();
        write_atomic(&f, "twee").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "twee");
        assert!(!t.path().join("game.json.tmp").exists());
    }

    #[test]
    fn is_within_normalizes() {
        assert!(!is_within(Path::new(r"C:\a\..\b"), Path::new(r"C:\a")));
        assert!(is_within(Path::new(r"C:\a\..\b"), Path::new(r"C:\b")));
        assert!(is_within(Path::new(r"\\?\C:\x\y"), Path::new(r"C:\x")));
        assert!(is_within(Path::new(r"C:\x\y"), Path::new(r"\\?\C:\X")));
        assert!(is_within(Path::new("C:/x/y"), Path::new(r"C:\x")));
        assert!(is_within(
            Path::new(r"\\?\UNC\srv\share\g"),
            Path::new(r"\\SRV\share")
        ));
        assert!(!is_within(Path::new(r"C:\x\..\.."), Path::new(r"C:\x")));
    }

    #[test]
    fn is_within_keeps_trailing_dot_and_slashes() {
        assert!(!is_within(
            Path::new(r"C:\lib\Game\x"),
            Path::new(r"C:\lib\Game.")
        ));
        assert!(is_within(
            Path::new(r"\\?\C:\lib\Game.\x"),
            Path::new(r"C:\lib\Game.")
        ));
        assert!(is_within(
            Path::new("C:/lib/Game./x"),
            Path::new(r"C:\lib\Game.")
        ));
        assert!(!is_within(
            Path::new("C:/lib/Game/x"),
            Path::new("C:/lib/Game.")
        ));
        assert_eq!(
            extended(Path::new("C:/lib/Game.")),
            PathBuf::from(r"\\?\C:\lib\Game.")
        );
    }

    #[test]
    fn extended_relative_slash_and_dotdot() {
        assert_eq!(
            extended(Path::new(r"C:\a\..\b")),
            PathBuf::from(r"\\?\C:\b")
        );
        assert_eq!(extended(Path::new("C:/a/b")), PathBuf::from(r"\\?\C:\a\b"));
        let rel = extended(Path::new("relatief"));
        assert!(rel.to_string_lossy().starts_with(r"\\?\"));
        assert!(rel.to_string_lossy().ends_with(r"\relatief"));
        // A trailing dot/space is preserved on a clean absolute path.
        assert_eq!(
            extended(Path::new(r"C:\a\Game.")),
            PathBuf::from(r"\\?\C:\a\Game.")
        );
        assert_eq!(
            extended(Path::new(r"C:\a\Foo ")),
            PathBuf::from(r"\\?\C:\a\Foo ")
        );
    }

    #[test]
    fn trailing_dot_folder_moves_the_right_one() {
        let t = tempfile::tempdir().unwrap();
        let dot = t.path().join("Game.");
        let plain = t.path().join("Game");
        for (d, c) in [(&dot, "dot"), (&plain, "plain")] {
            fs::create_dir(extended(d)).unwrap();
            fs::write(extended(&d.join("f.txt")), c).unwrap();
        }
        let to = t.path().join("Moved");
        safe_rename(&dot, &to).unwrap();
        assert_eq!(
            fs::read_to_string(extended(&to.join("f.txt"))).unwrap(),
            "dot"
        );
        assert_eq!(
            fs::read_to_string(extended(&plain.join("f.txt"))).unwrap(),
            "plain"
        );
        assert!(!extended(&dot).exists());
    }

    #[test]
    fn write_atomic_keeps_foreign_tmp() {
        let t = tempfile::tempdir().unwrap();
        let foreign = t.path().join("game.json.tmp");
        fs::write(&foreign, "van de gebruiker").unwrap();
        let f = t.path().join("game.json");
        write_atomic(&f, "nieuw").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "nieuw");
        assert_eq!(fs::read(&foreign).unwrap(), b"van de gebruiker");
        let names: Vec<_> = fs::read_dir(t.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn is_within_case_insensitive() {
        assert!(is_within(Path::new(r"C:\A\b\c"), Path::new(r"c:\a")));
        assert!(!is_within(Path::new(r"C:\AB"), Path::new(r"C:\A")));
        assert!(is_within(Path::new(r"C:\x"), Path::new(r"C:\x")));
    }

    #[test]
    fn free_space_positive() {
        let t = tempfile::tempdir().unwrap();
        assert!(free_space(t.path()).unwrap() > 0);
        assert!(free_space(&t.path().join("niet").join("bestaand")).unwrap() > 0);
    }

    #[test]
    fn copy_new_file_copies() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a.bin"), t.path().join("b.bin"));
        fs::write(&a, "INHOUD").unwrap();
        copy_new_file(&a, &b).unwrap();
        assert_eq!(fs::read_to_string(&b).unwrap(), "INHOUD");
        assert_eq!(fs::read_to_string(&a).unwrap(), "INHOUD");
        let names: Vec<_> = fs::read_dir(t.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".pgl-tmp")), "{names:?}");
    }

    #[test]
    fn copy_new_file_refuses_existing() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a.bin"), t.path().join("b.bin"));
        fs::write(&a, "NIEUW").unwrap();
        fs::write(&b, "OUD").unwrap();
        let e = copy_new_file(&a, &b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&b).unwrap(), "OUD");
        assert!(!t.path().join("b.bin.pgl-tmp").exists());
    }

    #[test]
    fn copy_new_file_special_names() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("~x~");
        fs::create_dir(&dir).unwrap();
        let (a, b) = (dir.join("セーブ [1].save"), dir.join("セーブ [2].save"));
        fs::write(&a, "データ").unwrap();
        copy_new_file(&a, &b).unwrap();
        assert_eq!(fs::read_to_string(&b).unwrap(), "データ");
    }
}
