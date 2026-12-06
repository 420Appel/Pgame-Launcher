//! MTool (separate translation/trainer tool): setting the folder, recognizing, engine check and
//! starting. From the MTool folder the launcher only runs `Tool\MTool.exe`, with the path of the
//! game exe as the only argument. Only when installing/updating from the official zip does the
//! launcher write into the managed folder `%LOCALAPPDATA%\PgameLauncher\tools\MTool` (overwrite,
//! never delete).

use crate::attachments::is_reparse;
use crate::model::Engine;
use crate::sevenzip::{ArchiveError, Extractor};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// `<dir>\Tool\MTool.exe`, only if that is a regular file (no symlink, junction or other reparse
/// point, also not via `Tool` itself).
pub fn mtool_exe(dir: &Path) -> Option<PathBuf> {
    let tool = dir.join("Tool");
    let real_dir = fs::symlink_metadata(&tool)
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m));
    if !real_dir {
        return None;
    }
    let exe = tool.join("MTool.exe");
    fs::symlink_metadata(&exe)
        .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && !is_reparse(&m))
        .then_some(exe)
}

/// Engines MTool supports (exactly these seven).
pub fn supported(engine: Engine) -> bool {
    matches!(
        engine,
        Engine::RpgMakerVxAce
            | Engine::RpgMakerMv
            | Engine::RpgMakerMz
            | Engine::WolfRpg
            | Engine::KiriKiri
            | Engine::TyranoScript
            | Engine::RenPy
    )
}

/// Places that are searched automatically (only check, never create anything).
pub fn default_candidates() -> Vec<PathBuf> {
    let mut v = candidates_from(None, std::env::var_os("USERPROFILE"));
    if let Some(t) = managed_tools_dir() {
        v.insert(0, t.join("MTool"));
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
                .join("MTool"),
        );
    }
    v.push(PathBuf::from(r"D:\Tools\MTool"));
    v.push(PathBuf::from(r"C:\Tools\MTool"));
    if let Some(p) = profile.filter(|p| !p.is_empty()) {
        v.push(PathBuf::from(p).join("Downloads").join("MTool"));
    }
    v
}

/// First candidate with a valid `Tool\MTool.exe`.
pub fn detect(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|c| mtool_exe(c).is_some()).cloned()
}

/// Managed folder for tools: `%LOCALAPPDATA%\PgameLauncher\tools`, in portable mode `<exe
/// folder>\data\tools`.
pub fn managed_tools_dir() -> Option<PathBuf> {
    crate::paths::current().map(|r| r.tools_dir.clone())
}

fn norm_entry(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_string()
}

/// Is this the official MTool zip? Only if the list contains both exact paths
/// (`MTool/Tool/MTool.exe` and `MTool/Tool/loaders/MToolLauncher.exe`, with `/` or `\`).
pub fn is_mtool_package(listing: &[String]) -> bool {
    let has = |want: &str| listing.iter().any(|p| norm_entry(p) == want);
    has("MTool/Tool/MTool.exe") && has("MTool/Tool/loaders/MToolLauncher.exe")
}

fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink() || is_reparse(&m))
}

fn archive_err(e: ArchiveError) -> String {
    let detail = match e {
        ArchiveError::DiskFull => crate::i18n::tr("mtool.disk_full", &[]),
        ArchiveError::Corrupt(d) | ArchiveError::Tool(d) | ArchiveError::Other(d) => d,
        other => format!("{other:?}"),
    };
    crate::i18n::tr("mtool.install_failed", &[("error", &detail)])
}

/// Where MTool must not go: the library and the launcher's program folder.
pub struct TargetRules<'a> {
    pub library: Option<&'a Path>,
    pub exe_dir: Option<&'a Path>,
    /// Portable mode: `<exe folder>\data\tools`, the only part of the program folder that is
    /// allowed.
    pub portable_tools: Option<&'a Path>,
}

/// Checks and creates the parent folder chosen by the user for MTool (result goes under
/// `<folder>\MTool`). Returns the folder if it is usable.
pub fn validate_target(dir: &Path, rules: &TargetRules) -> Result<PathBuf, String> {
    use crate::i18n::tr;
    use crate::import::folder_scan::is_under;
    use std::path::Component;
    if !dir.is_absolute()
        || dir
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(tr("mtool.target_relative", &[]));
    }
    if !dir.components().any(|c| matches!(c, Component::Normal(_))) {
        return Err(tr("mtool.target_root", &[]));
    }
    if rules.library.is_some_and(|lib| is_under(dir, lib)) {
        return Err(tr("mtool.target_in_library", &[]));
    }
    if rules.exe_dir.is_some_and(|exe| is_under(dir, exe))
        && !rules.portable_tools.is_some_and(|pt| is_under(dir, pt))
    {
        return Err(tr("mtool.target_in_app", &[]));
    }
    let chain_has_link = |d: &Path| d.ancestors().any(is_link);
    if chain_has_link(dir) {
        return Err(tr("mtool.target_link", &[]));
    }
    let not_writable =
        |e: &dyn std::fmt::Display| tr("mtool.target_not_writable", &[("error", &e.to_string())]);
    fs::create_dir_all(dir).map_err(|e| not_writable(&e))?;
    // Again: a link may have appeared between the check and the creation.
    if chain_has_link(dir) {
        return Err(tr("mtool.target_link", &[]));
    }
    // Write test with an own, unique temporary file that disappears right away.
    let probe = dir.join(format!(".pgl-write-test-{}.tmp", std::process::id()));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| not_writable(&e))?;
    let _ = fs::remove_file(&probe);
    Ok(dir.to_path_buf())
}

/// Installs or updates MTool from the official zip: extracts `MTool\` with overwriting into
/// `tools_dir` (result `tools_dir\MTool`). Nothing is ever deleted. Returns the path of the MTool
/// folder.
pub fn install_from_zip(
    ex: &dyn Extractor,
    zip: &Path,
    tools_dir: &Path,
) -> Result<PathBuf, String> {
    let listing = ex.list(zip, None).map_err(archive_err)?;
    let paths: Vec<String> = listing.entries.iter().map(|e| e.path.clone()).collect();
    if !is_mtool_package(&paths) {
        return Err(crate::i18n::tr("mtool.not_package", &[]));
    }
    // Everything must be under `MTool/`: this way the extraction cannot write anywhere else.
    let safe = paths.iter().all(|p| {
        let n = norm_entry(p);
        (n == "MTool" || n.starts_with("MTool/"))
            && !n.contains(':')
            && !n.split('/').any(|c| c == "..")
    });
    if !safe {
        return Err(crate::i18n::tr("mtool.not_package", &[]));
    }
    let target = tools_dir.join("MTool");
    if is_link(tools_dir)
        || is_link(&target)
        || is_link(&target.join("Tool"))
        || is_link(&target.join("Tool").join("loaders"))
    {
        return Err(crate::i18n::tr("mtool.target_link", &[]));
    }
    fs::create_dir_all(tools_dir)
        .map_err(|e| crate::i18n::tr("mtool.install_failed", &[("error", &e.to_string())]))?;
    ex.extract_overwrite(zip, tools_dir, None, &AtomicBool::new(false), &mut |_| {})
        .map_err(archive_err)?;
    if mtool_exe(&target).is_none() {
        return Err(crate::i18n::tr("mtool.invalid", &[]));
    }
    Ok(target)
}

/// Starts a process; behind a trait so tests run nothing.
pub trait Spawner {
    fn spawn(&self, exe: &Path, args: &[OsString], cwd: &Path) -> std::io::Result<u32>;
}

/// Real start: detached from the launcher, without a shell.
pub struct RealSpawner;

impl Spawner for RealSpawner {
    fn spawn(&self, exe: &Path, args: &[OsString], cwd: &Path) -> std::io::Result<u32> {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        std::process::Command::new(exe)
            .args(args)
            .current_dir(cwd)
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map(|c| c.id())
    }
}

/// Starts `<dir>\Tool\MTool.exe` with the literal path of the game exe as the only argument and
/// `<dir>\Tool` as working folder. If the folder is no longer valid, nothing is run.
pub fn start_with_mtool(sp: &dyn Spawner, dir: &Path, game_exe: &Path) -> Result<u32, String> {
    let exe = mtool_exe(dir).ok_or_else(|| crate::i18n::tr("mtool.invalid", &[]))?;
    let cwd = dir.join("Tool");
    sp.spawn(&exe, &[game_exe.as_os_str().to_os_string()], &cwd)
        .map_err(|e| {
            let mut msg = crate::i18n::tr("mtool.start_failed", &[("error", &e.to_string())]);
            if e.raw_os_error() == Some(5) {
                msg.push_str(". ");
                msg.push_str(&crate::i18n::tr("mtool.av_hint", &[]));
            }
            msg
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
            "mtool.zip".into(),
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

    const OFFICIAL: [&str; 2] = [
        "MTool/Tool/MTool.exe",
        "MTool/Tool/loaders/MToolLauncher.exe",
    ];

    #[test]
    fn recognises_official_layout() {
        let fwd: Vec<String> = OFFICIAL.iter().map(|s| s.to_string()).collect();
        assert!(is_mtool_package(&fwd));
        let back = vec![
            r"MTool\Tool\MTool.exe".to_string(),
            r"MTool\Tool\loaders\MToolLauncher.exe".to_string(),
        ];
        assert!(is_mtool_package(&back));
        assert!(!is_mtool_package(&fwd[..1]));
    }

    #[test]
    fn game_zip_with_stray_mtool_exe_is_not_mtool() {
        let l = vec![
            "Game/MTool.exe".to_string(),
            "Game/Tool/MTool.exe".to_string(),
            "Game/loaders/MToolLauncher.exe".to_string(),
            "Other/MTool/Tool/MTool.exe".to_string(),
            "Other/MTool/Tool/loaders/MToolLauncher.exe".to_string(),
        ];
        assert!(!is_mtool_package(&l));
    }

    #[test]
    fn install_extracts_and_sets_path() {
        let ex = fake_zip(&OFFICIAL);
        let tools = tempdir().unwrap();
        let dir = tools.path().join("tools");
        let got = install_from_zip(&ex, Path::new("mtool.zip"), &dir).unwrap();
        assert_eq!(got, dir.join("MTool"));
        assert!(mtool_exe(&got).is_some());
    }

    #[test]
    fn install_refuses_non_package() {
        let ex = fake_zip(&["Game/Game.exe"]);
        let tools = tempdir().unwrap();
        assert!(install_from_zip(&ex, Path::new("mtool.zip"), tools.path()).is_err());
        assert!(!tools.path().join("MTool").exists());
    }

    #[test]
    fn install_refuses_colon_entries() {
        let ex = fake_zip(&[OFFICIAL[0], OFFICIAL[1], "MTool/Tool/a:stream"]);
        let tools = tempdir().unwrap();
        assert!(install_from_zip(&ex, Path::new("mtool.zip"), tools.path()).is_err());
        assert!(!tools.path().join("MTool").exists());
    }

    #[test]
    fn install_refuses_junction_loaders() {
        let ex = fake_zip(&OFFICIAL);
        let real = tempdir().unwrap();
        let tools = tempdir().unwrap();
        fs::create_dir_all(tools.path().join("MTool").join("Tool")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(tools.path().join("MTool").join("Tool").join("loaders"))
            .arg(real.path())
            .output();
        if made.is_ok_and(|o| o.status.success()) {
            assert!(install_from_zip(&ex, Path::new("mtool.zip"), tools.path()).is_err());
            assert!(fs::read_dir(real.path()).unwrap().next().is_none());
        }
    }

    #[test]
    fn install_refuses_junction_target() {
        let ex = fake_zip(&OFFICIAL);
        let real = tempdir().unwrap();
        let tools = tempdir().unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(tools.path().join("MTool"))
            .arg(real.path())
            .output();
        if made.is_ok_and(|o| o.status.success()) {
            let r = install_from_zip(&ex, Path::new("mtool.zip"), tools.path());
            assert!(r.is_err());
            assert!(fs::read_dir(real.path()).unwrap().next().is_none());
        }
    }

    #[test]
    fn reinstall_overwrites_without_deleting() {
        let ex = fake_zip(&OFFICIAL);
        let tools = tempdir().unwrap();
        let t = install_from_zip(&ex, Path::new("mtool.zip"), tools.path()).unwrap();
        fs::write(t.join("Tool").join("MTool.exe"), b"old").unwrap();
        fs::write(t.join("Tool").join("extra.cfg"), b"mine").unwrap();
        install_from_zip(&ex, Path::new("mtool.zip"), tools.path()).unwrap();
        assert_eq!(fs::read(t.join("Tool").join("MTool.exe")).unwrap(), b"x");
        assert_eq!(fs::read(t.join("Tool").join("extra.cfg")).unwrap(), b"mine");
    }

    fn rules<'a>(
        lib: Option<&'a Path>,
        exe: Option<&'a Path>,
        portable: Option<&'a Path>,
    ) -> TargetRules<'a> {
        TargetRules {
            library: lib,
            exe_dir: exe,
            portable_tools: portable,
        }
    }

    #[test]
    fn target_must_be_absolute() {
        let r = rules(None, None, None);
        assert!(validate_target(Path::new(r"tools\x"), &r).is_err());
        assert!(validate_target(Path::new(""), &r).is_err());
    }

    #[test]
    fn target_refuses_drive_root_and_dotdot() {
        let r = rules(None, None, None);
        assert!(validate_target(Path::new(r"D:\"), &r).is_err());
        assert!(validate_target(Path::new(r"D:"), &r).is_err());
        let t = tempdir().unwrap();
        assert!(validate_target(&t.path().join("a").join("..").join("b"), &r).is_err());
    }

    #[test]
    fn target_refuses_library_and_inside() {
        let lib = tempdir().unwrap();
        let r = rules(Some(lib.path()), None, None);
        assert!(validate_target(lib.path(), &r).is_err());
        let inside = lib.path().join("tools");
        assert!(validate_target(&inside, &r).is_err());
        assert!(!inside.exists());
        let other = tempdir().unwrap();
        assert!(validate_target(other.path(), &r).is_ok());
    }

    #[test]
    fn target_refuses_app_dir_except_portable_tools() {
        let exe = tempdir().unwrap();
        let tools = exe.path().join("data").join("tools");
        let r = rules(None, Some(exe.path()), Some(&tools));
        assert!(validate_target(&exe.path().join("MyTools"), &r).is_err());
        assert!(validate_target(exe.path(), &r).is_err());
        assert!(validate_target(&exe.path().join("data"), &r).is_err());
        assert!(validate_target(&tools, &r).is_ok());
        assert!(tools.is_dir());
        let r2 = rules(None, Some(exe.path()), None);
        assert!(validate_target(&tools, &r2).is_err());
    }

    #[test]
    fn target_is_created_and_probe_cleaned() {
        let t = tempdir().unwrap();
        let dir = t.path().join("a").join("b");
        let got = validate_target(&dir, &rules(None, None, None)).unwrap();
        assert!(got.is_dir());
        assert!(fs::read_dir(&got).unwrap().next().is_none());
    }

    #[test]
    fn target_refuses_link_in_chain() {
        let real = tempdir().unwrap();
        let t = tempdir().unwrap();
        let link = t.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(real.path())
            .output();
        if made.is_ok_and(|o| o.status.success()) {
            let r = rules(None, None, None);
            assert!(validate_target(&link, &r).is_err());
            assert!(validate_target(&link.join("sub"), &r).is_err());
            assert!(fs::read_dir(real.path()).unwrap().next().is_none());
        }
    }

    #[test]
    fn target_refuses_file() {
        let t = tempdir().unwrap();
        let f = t.path().join("f.txt");
        fs::write(&f, b"x").unwrap();
        assert!(validate_target(&f, &rules(None, None, None)).is_err());
    }

    fn make_mtool(dir: &Path) {
        fs::create_dir_all(dir.join("Tool")).unwrap();
        fs::write(dir.join("Tool").join("MTool.exe"), b"x").unwrap();
    }

    #[test]
    fn mtool_exe_requires_regular_file() {
        let d = tempdir().unwrap();
        assert_eq!(mtool_exe(d.path()), None);
        fs::create_dir_all(d.path().join("Tool").join("MTool.exe")).unwrap();
        assert_eq!(mtool_exe(d.path()), None, "a directory is not an exe");
        let ok = tempdir().unwrap();
        make_mtool(ok.path());
        assert_eq!(
            mtool_exe(ok.path()),
            Some(ok.path().join("Tool").join("MTool.exe"))
        );
    }

    #[test]
    fn junction_tool_dir_is_invalid() {
        let real = tempdir().unwrap();
        make_mtool(real.path());
        let d = tempdir().unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(d.path().join("Tool"))
            .arg(real.path().join("Tool"))
            .output();
        if status.is_ok_and(|o| o.status.success()) {
            assert_eq!(mtool_exe(d.path()), None);
        }
    }

    #[test]
    fn supported_engines_exact() {
        for e in [
            Engine::RpgMakerVxAce,
            Engine::RpgMakerMv,
            Engine::RpgMakerMz,
            Engine::WolfRpg,
            Engine::KiriKiri,
            Engine::TyranoScript,
            Engine::RenPy,
        ] {
            assert!(supported(e), "{e:?}");
        }
        for e in [
            Engine::Unity,
            Engine::Godot,
            Engine::Html,
            Engine::NwJs,
            Engine::Unknown,
        ] {
            assert!(!supported(e), "{e:?}");
        }
    }

    #[test]
    fn detect_picks_first_valid() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        let c = tempdir().unwrap();
        make_mtool(b.path());
        make_mtool(c.path());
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
                PathBuf::from(r"C:\L\PgameLauncher\tools\MTool"),
                PathBuf::from(r"D:\Tools\MTool"),
                PathBuf::from(r"C:\Tools\MTool"),
                PathBuf::from(r"C:\U\Downloads\MTool"),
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
    fn start_passes_one_literal_arg() {
        let d = tempdir().unwrap();
        make_mtool(d.path());
        let game = PathBuf::from(r"D:\g\[RJ01] ゲーム ~v1\Game.exe");
        let fake = Fake::default();
        assert_eq!(start_with_mtool(&fake, d.path(), &game), Ok(42));
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, d.path().join("Tool").join("MTool.exe"));
        assert_eq!(calls[0].1, vec![game.as_os_str().to_os_string()]);
        assert_eq!(calls[0].2, d.path().join("Tool"));
    }

    #[test]
    fn access_denied_adds_antivirus_hint() {
        struct Denied;
        impl Spawner for Denied {
            fn spawn(&self, _: &Path, _: &[OsString], _: &Path) -> std::io::Result<u32> {
                Err(std::io::Error::from_raw_os_error(5))
            }
        }
        struct Other;
        impl Spawner for Other {
            fn spawn(&self, _: &Path, _: &[OsString], _: &Path) -> std::io::Result<u32> {
                Err(std::io::Error::from_raw_os_error(2))
            }
        }
        let d = tempdir().unwrap();
        make_mtool(d.path());
        let game = Path::new(r"D:\g\Game.exe");
        let e = start_with_mtool(&Denied, d.path(), game).unwrap_err();
        assert!(e.contains("antivirus"), "{e}");
        let e = start_with_mtool(&Other, d.path(), game).unwrap_err();
        assert!(!e.contains("antivirus"), "{e}");
    }

    #[test]
    fn vanished_dir_is_invalid() {
        let d = tempdir().unwrap();
        make_mtool(d.path());
        fs::remove_dir_all(d.path().join("Tool")).unwrap();
        let fake = Fake::default();
        assert!(start_with_mtool(&fake, d.path(), Path::new(r"D:\g\Game.exe")).is_err());
        assert!(fake.calls.borrow().is_empty(), "nothing executed");
    }
}
