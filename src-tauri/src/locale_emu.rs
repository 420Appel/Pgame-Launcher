//! Locale Emulator (separate tool, plug-in like MTool): setting the folder, recognizing, installing
//! from the official zip, starting and the "looks Japanese" hint. From the LE folder the launcher
//! only runs `LEProc.exe`, with the literal path of the game exe as the only argument (never `-run`
//! or any other switch) and the game exe's folder as working folder. Without `.le.config` LE itself
//! uses the first global profile or creates a ja-JP profile; the launcher never writes a
//! `.le.config` (reading it to see whether a game looks Japanese is allowed). Only when installing
//! from the zip does the launcher write to `<chosen folder>\LocaleEmulator` (overwrite, never
//! delete).

use crate::attachments::is_reparse;
use crate::model::Engine;
use crate::mtool::{Spawner, managed_tools_dir};
use crate::sevenzip::{ArchiveError, Extractor};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// The three files by which an LE zip is recognized (also the 2.5.0.1 update zip).
pub const PACKAGE: [&str; 3] = ["LEProc.exe", "LoaderDll.dll", "LocaleEmulator.dll"];

/// The files that must be together in one folder to be able to start LE. `LECommonLibrary.dll` is
/// only in the full zip (2.4.1.0); the 2.5.0.1 zip is an update that belongs on top of it. Without
/// that file `LEProc.exe` crashes immediately (FileNotFoundException) without a message.
pub const REQUIRED: [&str; 4] = [
    "LEProc.exe",
    "LoaderDll.dll",
    "LocaleEmulator.dll",
    "LECommonLibrary.dll",
];

/// The only `.exe` files that belong in the official LE zip.
const ALLOWED_EXES: [&str; 3] = ["LEProc.exe", "LEGUI.exe", "LEInstaller.exe"];

fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink() || is_reparse(&m))
}

fn is_regular_file(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && !is_reparse(&m))
}

/// `<dir>\LEProc.exe`, only if all three files are regular files and nothing in the folder chain
/// (`dir` and all its parent folders) is a symlink, junction or other reparse point.
pub fn le_exe(dir: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() || dir.ancestors().any(is_link) {
        return None;
    }
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    if !REQUIRED.iter().all(|f| is_regular_file(&dir.join(f))) {
        return None;
    }
    Some(dir.join("LEProc.exe"))
}

/// Is the folder otherwise valid, but only `LECommonLibrary.dll` missing? (Typically: only the
/// 2.5.0.1 zip extracted.)
pub fn missing_common(dir: &Path) -> bool {
    le_exe(dir).is_none()
        && dir.is_absolute()
        && !dir.ancestors().any(is_link)
        && PACKAGE.iter().all(|f| is_regular_file(&dir.join(f)))
        && !is_regular_file(&dir.join("LECommonLibrary.dll"))
}

/// May this folder be set as the LE folder? Valid, or only `LECommonLibrary.dll` missing (then
/// Settings shows how to finish LE: run `LEInstaller.exe`). Starting always requires `le_exe`
/// again.
pub fn settable(dir: &Path) -> bool {
    le_exe(dir).is_some() || missing_common(dir)
}

/// The message for an invalid LE folder: specific if only `LECommonLibrary.dll` is missing.
pub fn invalid_message(dir: &Path) -> String {
    if missing_common(dir) {
        crate::i18n::tr("le.missing_common", &[])
    } else {
        crate::i18n::tr("le.invalid", &[])
    }
}

/// Places that are searched automatically (only check, never create anything).
pub fn default_candidates() -> Vec<PathBuf> {
    let mut v = candidates_from(None, std::env::var_os("USERPROFILE"));
    if let Some(t) = managed_tools_dir() {
        v.insert(0, t.join("LocaleEmulator"));
    }
    v
}

fn candidates_from(local: Option<OsString>, profile: Option<OsString>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(l) = local.filter(|l| !l.is_empty()) {
        v.push(
            PathBuf::from(l)
                .join("PgameLauncher")
                .join("tools")
                .join("LocaleEmulator"),
        );
    }
    v.push(PathBuf::from(r"D:\Tools\Locale Emulator"));
    v.push(PathBuf::from(r"C:\Tools\Locale Emulator"));
    if let Some(p) = profile.filter(|p| !p.is_empty()) {
        v.push(PathBuf::from(p).join("Downloads").join("Locale Emulator"));
    }
    v
}

/// The folder with the LE files: `dir` itself, or (zip with a subfolder) a direct subfolder of it.
fn locate(dir: &Path) -> Option<PathBuf> {
    if le_exe(dir).is_some() {
        return Some(dir.to_path_buf());
    }
    let mut subs: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| le_exe(p).is_some())
        .collect();
    subs.sort();
    subs.into_iter().next()
}

/// First candidate with valid LE files; returns the folder with `LEProc.exe`.
pub fn detect(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find_map(|c| locate(c))
}

fn norm_entry(p: &str) -> String {
    p.replace('\\', "/").trim_matches('/').to_string()
}

fn split_entry(p: &str) -> (&str, &str) {
    match p.rfind('/') {
        Some(i) => (&p[..i], &p[i + 1..]),
        None => ("", p),
    }
}

/// Is this the LE release zip? Exactly one folder in the list (the top or one subfolder) contains
/// all three files. A game zip that happens to ship LE is not an LE zip: nothing may be outside
/// that folder and the only `.exe` files are `LEProc.exe`, `LEGUI.exe` and `LEInstaller.exe`.
/// Returns the folder (`""` = top level, otherwise `a/b` with `/`).
pub fn package_dir(listing: &[String]) -> Option<String> {
    let entries: Vec<String> = listing
        .iter()
        .map(|p| norm_entry(p))
        .filter(|p| !p.is_empty())
        .collect();
    let mut dirs: Vec<String> = Vec::new();
    for e in &entries {
        let (d, n) = split_entry(e);
        if !n.eq_ignore_ascii_case(PACKAGE[0]) || dirs.iter().any(|x| x.eq_ignore_ascii_case(d)) {
            continue;
        }
        let has = |want: &str| {
            entries.iter().any(|o| {
                let (od, on) = split_entry(o);
                od.eq_ignore_ascii_case(d) && on.eq_ignore_ascii_case(want)
            })
        };
        if PACKAGE.iter().all(|w| has(w)) {
            dirs.push(d.to_string());
        }
    }
    if dirs.len() != 1 {
        return None;
    }
    let dir = dirs.remove(0);
    let low = dir.to_lowercase();
    let outside = !dir.is_empty()
        && entries.iter().any(|e| {
            let l = e.to_lowercase();
            // Allowed: the folder itself, everything below it and the parent folder entries.
            !(l == low || l.starts_with(&format!("{low}/")) || low.starts_with(&format!("{l}/")))
        });
    let foreign_exe = entries.iter().any(|e| {
        let (_, n) = split_entry(e);
        n.to_lowercase().ends_with(".exe")
            && !ALLOWED_EXES.iter().any(|a| a.eq_ignore_ascii_case(n))
    });
    (!outside && !foreign_exe).then_some(dir)
}

/// Is this the LE release zip? (see `package_dir`)
pub fn is_le_package(listing: &[String]) -> bool {
    package_dir(listing).is_some()
}

fn archive_err(e: ArchiveError) -> String {
    let detail = match e {
        ArchiveError::DiskFull => crate::i18n::tr("mtool.disk_full", &[]),
        ArchiveError::Corrupt(d) | ArchiveError::Tool(d) | ArchiveError::Other(d) => d,
        other => format!("{other:?}"),
    };
    crate::i18n::tr("le.install_failed", &[("error", &detail)])
}

/// Installs or updates Locale Emulator from the official zip: extracts the whole zip with
/// overwriting into `tools_dir\LocaleEmulator`. If the files in the zip are in a subfolder,
/// `LEProc.exe` ends up in `tools_dir\LocaleEmulator\<subfolder>`; that folder is returned and is
/// what is saved in the settings. (This way nothing has to be moved or deleted; `detect` therefore
/// also looks one level deeper.) Nothing is ever deleted. Returns the folder that directly contains
/// `LEProc.exe` (also if only `LECommonLibrary.dll` is still missing there, see `missing_common`).
pub fn install_from_zip(
    ex: &dyn Extractor,
    zip: &Path,
    tools_dir: &Path,
) -> Result<PathBuf, String> {
    use crate::i18n::tr;
    let listing = ex.list(zip, None).map_err(archive_err)?;
    let paths: Vec<String> = listing.entries.iter().map(|e| e.path.clone()).collect();
    let Some(sub) = package_dir(&paths) else {
        return Err(tr("le.not_package", &[]));
    };
    // No absolute paths, drive letters, streams or `..`: the extraction only writes under the
    // target folder.
    let safe = paths.iter().all(|p| {
        let raw = p.replace('\\', "/");
        let n = norm_entry(p);
        !raw.starts_with('/') && !n.contains(':') && !n.split('/').any(|c| c == ".." || c == ".")
    });
    if !safe {
        return Err(tr("le.not_package", &[]));
    }
    let target = tools_dir.join("LocaleEmulator");
    let result = sub
        .split('/')
        .filter(|c| !c.is_empty())
        .fold(target.clone(), |acc, c| acc.join(c));
    if is_link(tools_dir)
        || result
            .ancestors()
            .take_while(|a| *a != tools_dir)
            .any(is_link)
    {
        return Err(tr("le.target_link", &[]));
    }
    fs::create_dir_all(&target)
        .map_err(|e| tr("le.install_failed", &[("error", &e.to_string())]))?;
    // Again: a link may have appeared between the check and the creation.
    if is_link(&target) {
        return Err(tr("le.target_link", &[]));
    }
    ex.extract_overwrite(zip, &target, None, &AtomicBool::new(false), &mut |_| {})
        .map_err(archive_err)?;
    // Only the update zip (2.5.0.1) extracted: do return the folder, Settings explains that
    // `LEInstaller.exe` or the full zip is still needed.
    if !settable(&result) {
        return Err(invalid_message(&result));
    }
    Ok(result)
}

/// Starts `<dir>\LEProc.exe` with the literal path of the game exe as the only argument and the
/// game exe's folder as working folder. If the folder is no longer valid, nothing is run.
pub fn start_with_le(sp: &dyn Spawner, dir: &Path, game_exe: &Path) -> Result<u32, String> {
    use crate::i18n::tr;
    let exe = le_exe(dir).ok_or_else(|| invalid_message(dir))?;
    let cwd = game_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(dir);
    sp.spawn(&exe, &[game_exe.as_os_str().to_os_string()], cwd)
        .map_err(|e| {
            let mut msg = tr("le.start_failed", &[("error", &e.to_string())]);
            if e.raw_os_error() == Some(5) {
                msg.push_str(". ");
                msg.push_str(&tr("mtool.av_hint", &[]));
            }
            msg
        })
}

/// Is this a 64-bit program (machine type x64 or ARM64 in the PE header)? Locale Emulator only
/// works for 32-bit target programs. Read only; when in doubt (unreadable, not a PE) `false`, so
/// nothing is ever blocked wrongly.
pub fn exe_is_64bit(exe: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<bool> {
        let mut f = fs::File::open(exe)?;
        let mut dos = [0u8; 0x40];
        f.read_exact(&mut dos)?;
        if &dos[..2] != b"MZ" {
            return Ok(false);
        }
        let pe = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]);
        if pe > 0x1000_0000 {
            return Ok(false);
        }
        f.seek(SeekFrom::Start(u64::from(pe)))?;
        let mut hdr = [0u8; 6];
        f.read_exact(&mut hdr)?;
        if &hdr[..4] != b"PE\0\0" {
            return Ok(false);
        }
        let machine = u16::from_le_bytes([hdr[4], hdr[5]]);
        Ok(matches!(machine, 0x8664 | 0xAA64))
    };
    read().unwrap_or(false)
}

fn is_cjk_or_kana(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF   // hiragana + katakana
        | 0x31F0..=0x31FF // katakana extension
        | 0x3400..=0x4DBF // CJK extension A
        | 0x4E00..=0x9FFF // CJK
        | 0xF900..=0xFAFF // CJK compatibility
        | 0xFF66..=0xFF9F // half-width katakana
    )
}

/// Does the text contain a DLsite code (`RJ`/`VJ` + 6 to 8 digits, separate from other
/// letters/digits)?
fn has_dlsite_code(s: &str) -> bool {
    let b: Vec<char> = s.chars().collect();
    let alnum = |i: usize| b.get(i).is_some_and(|c| c.is_alphanumeric());
    for i in 0..b.len() {
        let is_prefix = matches!(b[i], 'R' | 'r' | 'V' | 'v')
            && b.get(i + 1).is_some_and(|c| matches!(c, 'J' | 'j'));
        if !is_prefix || (i > 0 && alnum(i - 1)) {
            continue;
        }
        let digits = b[i + 2..].iter().take_while(|c| c.is_ascii_digit()).count();
        if (6..=8).contains(&digits) && !alnum(i + 2 + digits) {
            return true;
        }
    }
    false
}

/// Engines whose games usually need a Japanese locale.
fn engine_hints_japanese(engine: Engine) -> bool {
    matches!(engine, Engine::KiriKiri | Engine::AliceSoft)
}

/// Does this game look Japanese (and so might a Japanese locale be needed)? Yes for kana or CJK in
/// title or folder name, an RJ/VJ code, engine AliceSoft or KiriKiri, or an existing
/// `<exe>.le.config` next to the exe.
pub fn looks_japanese(title: &str, folder: &str, engine: Engine, exe: Option<&Path>) -> bool {
    title.chars().any(is_cjk_or_kana)
        || folder.chars().any(is_cjk_or_kana)
        || has_dlsite_code(title)
        || has_dlsite_code(folder)
        || engine_hints_japanese(engine)
        || exe.is_some_and(|e| {
            let mut name = e.as_os_str().to_os_string();
            name.push(".le.config");
            is_regular_file(Path::new(&name))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sevenzip::{FakeArchive, FakeExtractor};
    use std::cell::RefCell;
    use tempfile::tempdir;

    fn fake_zip(files: &[&str]) -> FakeExtractor {
        let mut ex = FakeExtractor::default();
        ex.archives.insert(
            "le.zip".into(),
            FakeArchive {
                files: files
                    .iter()
                    .map(|f| (f.to_string(), b"x".to_vec()))
                    .collect(),
                header_encrypted: false,
                ..Default::default()
            },
        );
        ex
    }

    fn strings(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    const FLAT: [&str; 6] = [
        "LEProc.exe",
        "LEGUI.exe",
        "LoaderDll.dll",
        "LocaleEmulator.dll",
        "LECommonLibrary.dll",
        "LEConfig.xml",
    ];

    /// Like the official 2.5.0.1 zip: an update without `LECommonLibrary.dll`.
    const UPDATE_ONLY: [&str; 5] = [
        "LEProc.exe",
        "LEGUI.exe",
        "LEInstaller.exe",
        "LoaderDll.dll",
        "LocaleEmulator.dll",
    ];

    fn make_le(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        for f in REQUIRED {
            fs::write(dir.join(f), b"x").unwrap();
        }
    }

    #[test]
    fn le_exe_requires_all_four_files() {
        let d = tempdir().unwrap();
        assert_eq!(le_exe(d.path()), None);
        assert!(REQUIRED.contains(&"LECommonLibrary.dll"));
        for (i, f) in REQUIRED.iter().enumerate() {
            fs::write(d.path().join(f), b"x").unwrap();
            let expect = (i == REQUIRED.len() - 1).then(|| d.path().join("LEProc.exe"));
            assert_eq!(le_exe(d.path()), expect, "after {f}");
        }
        // A folder is not a file.
        let m = tempdir().unwrap();
        make_le(m.path());
        fs::remove_file(m.path().join("LoaderDll.dll")).unwrap();
        fs::create_dir(m.path().join("LoaderDll.dll")).unwrap();
        assert_eq!(le_exe(m.path()), None);
        // Relative path or missing folder.
        assert_eq!(le_exe(Path::new("Locale Emulator")), None);
        assert_eq!(le_exe(&d.path().join("nope")), None);
    }

    #[test]
    fn junction_in_chain_is_invalid() {
        let real = tempdir().unwrap();
        make_le(real.path());
        let d = tempdir().unwrap();
        let link = d.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(real.path())
            .output();
        if made.is_ok_and(|o| o.status.success()) {
            assert_eq!(le_exe(&link), None);
            // Also a regular subfolder under a link.
            let sub = real.path().join("sub");
            make_le(&sub);
            assert_eq!(le_exe(&link.join("sub")), None);
        }
    }

    #[test]
    fn junction_file_dir_is_invalid() {
        // An LE folder where one of the files comes via a link folder does not count.
        let real = tempdir().unwrap();
        make_le(real.path());
        let d = tempdir().unwrap();
        let link = d.path().join("le");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(real.path())
            .output();
        if made.is_ok_and(|o| o.status.success()) {
            assert_eq!(detect(&[link]), None);
        }
    }

    #[test]
    fn recognises_le_package() {
        assert_eq!(package_dir(&strings(&FLAT)), Some(String::new()));
        let sub: Vec<String> = FLAT
            .iter()
            .map(|f| format!("Locale.Emulator.2.5.0.1/{f}"))
            .collect();
        assert_eq!(
            package_dir(&sub),
            Some("Locale.Emulator.2.5.0.1".to_string())
        );
        let back = strings(&[
            r"LE\LEProc.exe",
            r"LE\LoaderDll.dll",
            r"LE\LocaleEmulator.dll",
            r"LE\Lang\en.xml",
        ]);
        assert_eq!(package_dir(&back), Some("LE".to_string()));
        // Case does not matter; folder entries of the parent folder are allowed.
        let mixed = strings(&[
            "LE",
            "LE/leproc.EXE",
            "LE/loaderdll.dll",
            "LE/localeemulator.dll",
        ]);
        assert!(is_le_package(&mixed));
        // One of the three is missing.
        assert!(!is_le_package(&strings(&FLAT[..2])));
        assert!(!is_le_package(&strings(&[
            "LE/LEProc.exe",
            "LE/LoaderDll.dll"
        ])));
    }

    #[test]
    fn game_zip_with_stray_leproc_is_not_le() {
        // LEProc.exe without the DLLs.
        assert!(!is_le_package(&strings(&[
            "Game/LEProc.exe",
            "Game/Game.exe"
        ])));
        // Game that ships LE: a different exe or content outside the LE folder.
        assert!(!is_le_package(&strings(&[
            "Game/Game.exe",
            "Game/LE/LEProc.exe",
            "Game/LE/LoaderDll.dll",
            "Game/LE/LocaleEmulator.dll",
        ])));
        assert!(!is_le_package(&strings(&[
            "Game/data.bin",
            "Game/LE/LEProc.exe",
            "Game/LE/LoaderDll.dll",
            "Game/LE/LocaleEmulator.dll",
        ])));
        // Two folders with all three: ambiguous.
        let two = strings(&[
            "A/LEProc.exe",
            "A/LoaderDll.dll",
            "A/LocaleEmulator.dll",
            "B/LEProc.exe",
            "B/LoaderDll.dll",
            "B/LocaleEmulator.dll",
        ]);
        assert!(!is_le_package(&two));
        // The files spread over folders.
        assert!(!is_le_package(&strings(&[
            "LE/LEProc.exe",
            "LE/LoaderDll.dll",
            "Other/LocaleEmulator.dll",
        ])));
    }

    #[test]
    fn install_extracts_flat_zip_and_sets_path() {
        let ex = fake_zip(&FLAT);
        let tools = tempdir().unwrap();
        let dir = tools.path().join("tools");
        let got = install_from_zip(&ex, Path::new("le.zip"), &dir).unwrap();
        assert_eq!(got, dir.join("LocaleEmulator"));
        assert!(le_exe(&got).is_some());
        assert_eq!(detect(std::slice::from_ref(&got)), Some(got));
    }

    #[test]
    fn update_only_zip_needs_an_existing_full_install() {
        // The 2.5.0.1 zip is recognized, but alone is not enough: LEProc crashes without
        // LECommonLibrary.dll. Then a clear message.
        assert!(is_le_package(&strings(&UPDATE_ONLY)));
        let tools = tempdir().unwrap();
        // Extracted and returned (so the folder can be set and opened), but not ready to start yet:
        // LEInstaller.exe or the full zip is still needed.
        let dir =
            install_from_zip(&fake_zip(&UPDATE_ONLY), Path::new("le.zip"), tools.path()).unwrap();
        assert_eq!(dir, tools.path().join("LocaleEmulator"));
        assert!(missing_common(&dir));
        assert!(le_exe(&dir).is_none());
        assert!(settable(&dir));
        assert_eq!(
            invalid_message(&dir),
            crate::i18n::tr("le.missing_common", &[])
        );
        // On top of a full installation (2.4.1.0): valid.
        install_from_zip(&fake_zip(&FLAT), Path::new("le.zip"), tools.path()).unwrap();
        let got =
            install_from_zip(&fake_zip(&UPDATE_ONLY), Path::new("le.zip"), tools.path()).unwrap();
        assert!(le_exe(&got).is_some());
        assert!(!missing_common(&got));
    }

    #[test]
    fn settable_accepts_valid_or_only_missing_common() {
        let d = tempdir().unwrap();
        assert!(!settable(d.path()));
        for f in PACKAGE {
            fs::write(d.path().join(f), b"x").unwrap();
        }
        assert!(settable(d.path()));
        fs::write(d.path().join("LECommonLibrary.dll"), b"x").unwrap();
        assert!(settable(d.path()));
        fs::remove_file(d.path().join("LoaderDll.dll")).unwrap();
        assert!(!settable(d.path()));
        assert!(!settable(Path::new("relatief")));
    }

    #[test]
    fn install_with_subfolder_returns_the_folder_holding_leproc() {
        let files: Vec<String> = FLAT
            .iter()
            .map(|f| format!("Locale Emulator/{f}"))
            .collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let ex = fake_zip(&refs);
        let tools = tempdir().unwrap();
        let got = install_from_zip(&ex, Path::new("le.zip"), tools.path()).unwrap();
        assert_eq!(
            got,
            tools.path().join("LocaleEmulator").join("Locale Emulator")
        );
        assert!(le_exe(&got).is_some());
        // Auto-detect also finds the folder from the managed folder.
        assert_eq!(detect(&[tools.path().join("LocaleEmulator")]), Some(got));
    }

    #[test]
    fn install_refuses_non_package_and_unsafe_entries() {
        let ex = fake_zip(&["Game/Game.exe"]);
        let tools = tempdir().unwrap();
        assert!(install_from_zip(&ex, Path::new("le.zip"), tools.path()).is_err());
        assert!(!tools.path().join("LocaleEmulator").exists());
        for bad in ["a:stream", "../evil.dll", "/abs.dll"] {
            let mut files = FLAT.to_vec();
            files.push(bad);
            let ex = fake_zip(&files);
            assert!(
                install_from_zip(&ex, Path::new("le.zip"), tools.path()).is_err(),
                "{bad}"
            );
            assert!(!tools.path().join("LocaleEmulator").exists(), "{bad}");
        }
    }

    #[test]
    fn install_refuses_junction_target() {
        let ex = fake_zip(&FLAT);
        let real = tempdir().unwrap();
        let tools = tempdir().unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(tools.path().join("LocaleEmulator"))
            .arg(real.path())
            .output();
        if made.is_ok_and(|o| o.status.success()) {
            let r = install_from_zip(&ex, Path::new("le.zip"), tools.path());
            assert!(r.is_err());
            assert!(fs::read_dir(real.path()).unwrap().next().is_none());
        }
    }

    #[test]
    fn reinstall_overwrites_without_deleting() {
        let ex = fake_zip(&FLAT);
        let tools = tempdir().unwrap();
        let t = install_from_zip(&ex, Path::new("le.zip"), tools.path()).unwrap();
        fs::write(t.join("LEProc.exe"), b"old").unwrap();
        fs::write(t.join("mine.cfg"), b"mine").unwrap();
        install_from_zip(&ex, Path::new("le.zip"), tools.path()).unwrap();
        assert_eq!(fs::read(t.join("LEProc.exe")).unwrap(), b"x");
        assert_eq!(fs::read(t.join("mine.cfg")).unwrap(), b"mine");
    }

    #[test]
    fn detect_picks_first_valid() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        let c = tempdir().unwrap();
        make_le(b.path());
        make_le(c.path());
        let list = vec![
            a.path().to_path_buf(),
            b.path().to_path_buf(),
            c.path().to_path_buf(),
        ];
        assert_eq!(detect(&list), Some(b.path().to_path_buf()));
        assert_eq!(detect(&list[..1]), None);
        assert_eq!(detect(&[]), None);
    }

    #[test]
    fn candidates_in_order() {
        let v = candidates_from(Some(r"C:\L".into()), Some(r"C:\U".into()));
        assert_eq!(
            v,
            vec![
                PathBuf::from(r"C:\L\PgameLauncher\tools\LocaleEmulator"),
                PathBuf::from(r"D:\Tools\Locale Emulator"),
                PathBuf::from(r"C:\Tools\Locale Emulator"),
                PathBuf::from(r"C:\U\Downloads\Locale Emulator"),
            ]
        );
        assert_eq!(candidates_from(None, None).len(), 2);
    }

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<(PathBuf, Vec<OsString>, PathBuf)>>,
    }
    impl Spawner for Fake {
        fn spawn(&self, exe: &Path, args: &[OsString], cwd: &Path) -> std::io::Result<u32> {
            self.calls
                .borrow_mut()
                .push((exe.to_path_buf(), args.to_vec(), cwd.to_path_buf()));
            Ok(42)
        }
    }

    #[test]
    fn start_passes_one_literal_arg_cwd_exe_dir() {
        let d = tempdir().unwrap();
        make_le(d.path());
        let game = PathBuf::from(r"D:\g\[RJ01] ゲーム ~v1\Game.exe");
        let fake = Fake::default();
        assert_eq!(start_with_le(&fake, d.path(), &game), Ok(42));
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, d.path().join("LEProc.exe"));
        assert_eq!(calls[0].1, vec![game.as_os_str().to_os_string()]);
        assert_eq!(calls[0].2, PathBuf::from(r"D:\g\[RJ01] ゲーム ~v1"));
    }

    #[test]
    fn never_uses_run_switch() {
        let d = tempdir().unwrap();
        make_le(d.path());
        let fake = Fake::default();
        start_with_le(&fake, d.path(), Path::new(r"D:\g\Game.exe")).unwrap();
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].1.len(), 1, "exactly one argument");
        assert!(
            calls[0]
                .1
                .iter()
                .all(|a| !a.to_string_lossy().starts_with('-')),
            "no switches"
        );
    }

    #[test]
    fn start_never_writes_le_config() {
        let d = tempdir().unwrap();
        make_le(d.path());
        let g = tempdir().unwrap();
        let exe = g.path().join("Game.exe");
        fs::write(&exe, b"x").unwrap();
        start_with_le(&Fake::default(), d.path(), &exe).unwrap();
        let names: Vec<_> = fs::read_dir(g.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, vec![OsString::from("Game.exe")]);
    }

    #[test]
    fn invalid_dir_executes_nothing() {
        let d = tempdir().unwrap();
        make_le(d.path());
        fs::remove_file(d.path().join("LocaleEmulator.dll")).unwrap();
        let fake = Fake::default();
        assert!(start_with_le(&fake, d.path(), Path::new(r"D:\g\Game.exe")).is_err());
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn access_denied_adds_antivirus_hint() {
        struct Denied;
        impl Spawner for Denied {
            fn spawn(&self, _: &Path, _: &[OsString], _: &Path) -> std::io::Result<u32> {
                Err(std::io::Error::from_raw_os_error(5))
            }
        }
        let d = tempdir().unwrap();
        make_le(d.path());
        let e = start_with_le(&Denied, d.path(), Path::new(r"D:\g\Game.exe")).unwrap_err();
        assert!(e.contains("antivirus"), "{e}");
    }

    #[test]
    fn looks_japanese_cases() {
        let j = |t: &str, f: &str, e: Engine| looks_japanese(t, f, e, None);
        // Kana or CJK in title or folder name.
        assert!(j("ひみつの部屋", "x", Engine::Unknown));
        assert!(j("Title", "ゲーム v1", Engine::Unknown));
        assert!(j("勇者", "x", Engine::Unknown));
        // RJ/VJ code.
        assert!(j("Title", "[RJ123456] Title", Engine::Unknown));
        assert!(j("Title", "VJ01234567 Title", Engine::Unknown));
        assert!(!j("Title", "ARJ123456", Engine::Unknown));
        assert!(!j("Title", "RJ12345", Engine::Unknown));
        // Engine.
        assert!(j("Title", "x", Engine::KiriKiri));
        assert!(j("Title", "x", Engine::AliceSoft));
        // Plain English.
        assert!(!j("Farm Dystopia", "Farm Dystopia v0.1", Engine::Unity));
        assert!(!j("Farm Dystopia", "Farm Dystopia", Engine::Unknown));
        // Existing .le.config next to the exe.
        let d = tempdir().unwrap();
        let exe = d.path().join("Game.exe");
        fs::write(&exe, b"x").unwrap();
        assert!(!looks_japanese("T", "T", Engine::Unknown, Some(&exe)));
        fs::write(d.path().join("Game.exe.le.config"), b"<x/>").unwrap();
        assert!(looks_japanese("T", "T", Engine::Unknown, Some(&exe)));
    }

    /// Minimal PE header: `MZ`, at 0x3C the offset of `PE\0\0`, then the machine type.
    fn fake_pe(machine: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x80 + 6];
        b[0] = b'M';
        b[1] = b'Z';
        b[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        b
    }

    #[test]
    fn exe_is_64bit_reads_the_pe_machine() {
        let d = tempdir().unwrap();
        let w = |name: &str, bytes: &[u8]| {
            let p = d.path().join(name);
            fs::write(&p, bytes).unwrap();
            p
        };
        assert!(!exe_is_64bit(&w("x86.exe", &fake_pe(0x014C))));
        assert!(exe_is_64bit(&w("x64.exe", &fake_pe(0x8664))));
        assert!(exe_is_64bit(&w("arm64.exe", &fake_pe(0xAA64))));
        // Unreadable or not a PE: do not block.
        assert!(!exe_is_64bit(&w("tekst.exe", b"hallo")));
        let mut bad = fake_pe(0x8664);
        bad[0x80] = b'X';
        assert!(!exe_is_64bit(&w("geenpe.exe", &bad)));
        let mut far = fake_pe(0x8664);
        far[0x3C..0x40].copy_from_slice(&0x7FFF_FFF0u32.to_le_bytes());
        assert!(!exe_is_64bit(&w("ver.exe", &far)));
        assert!(!exe_is_64bit(&d.path().join("bestaat niet [~] ゲーム.exe")));
    }
}
