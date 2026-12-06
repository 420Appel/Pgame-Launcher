//! Where the launcher's per-PC data lives: normally in AppData, in portable mode in `<exe
//! folder>\data\`. An empty file `portable` or `portable.txt` next to the exe turns on portable
//! mode. The library itself always stays at the configured library path.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// File names (next to the exe) that turn on portable mode.
pub const MARKERS: [&str; 2] = ["portable", "portable.txt"];

/// Folder for per-PC data next to the exe.
pub const DATA_DIR: &str = "data";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRoot {
    /// Portable mode is active (and the `data` folder is usable).
    pub portable: bool,
    /// A `portable` file exists, but `data\` could not be created or written; fell back to AppData.
    pub fallback: bool,
    /// Folder with `settings.json`.
    pub settings_dir: PathBuf,
    /// WebView2 user data; `None` lets Tauri/WebView2 choose the default location.
    pub webview_dir: Option<PathBuf>,
    /// Managed folder for tools (MTool).
    pub tools_dir: PathBuf,
    /// The `data` folder next to the exe (also filled on `fallback`, for the notice).
    pub data_dir: PathBuf,
}

fn has_marker(exe_dir: &Path) -> bool {
    MARKERS.iter().any(|m| exe_dir.join(m).is_file())
}

/// Creates `dir` and checks that it can be written to.
fn usable_dir(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-test.tmp");
    let ok = std::fs::write(&probe, b"").is_ok();
    if ok {
        let _ = std::fs::remove_file(&probe);
    }
    ok
}

/// Determines the data folders. `appdata` is the folder representing `%APPDATA%` (roaming) and
/// `local_appdata` `%LOCALAPPDATA%`; non-portable stays exactly as before.
pub fn data_root(exe_dir: &Path, appdata: &Path, local_appdata: &Path) -> DataRoot {
    let data_dir = exe_dir.join(DATA_DIR);
    let normal = |fallback: bool| DataRoot {
        portable: false,
        fallback,
        settings_dir: appdata.join("PgameLauncher"),
        webview_dir: None,
        tools_dir: local_appdata.join("PgameLauncher").join("tools"),
        data_dir: data_dir.clone(),
    };
    if !has_marker(exe_dir) {
        return normal(false);
    }
    if !usable_dir(&data_dir) {
        return normal(true);
    }
    DataRoot {
        portable: true,
        fallback: false,
        settings_dir: data_dir.clone(),
        webview_dir: Some(data_dir.join("webview")),
        tools_dir: data_dir.join("tools"),
        data_dir,
    }
}

static CURRENT: OnceLock<Option<DataRoot>> = OnceLock::new();

/// The data folders of this process (determined once); `None` without a config folder.
pub fn current() -> Option<&'static DataRoot> {
    CURRENT
        .get_or_init(|| {
            let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
            let appdata = dirs::config_dir()?;
            let local = std::env::var_os("LOCALAPPDATA")
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .or_else(dirs::data_local_dir)?;
            Some(data_root(&exe_dir, &appdata, &local))
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn roots() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir) {
        (tempdir().unwrap(), tempdir().unwrap(), tempdir().unwrap())
    }

    #[test]
    fn without_marker_everything_stays_in_appdata() {
        let (exe, app, local) = roots();
        let r = data_root(exe.path(), app.path(), local.path());
        assert!(!r.portable && !r.fallback);
        assert_eq!(r.settings_dir, app.path().join("PgameLauncher"));
        assert_eq!(r.webview_dir, None);
        assert_eq!(
            r.tools_dir,
            local.path().join("PgameLauncher").join("tools")
        );
        assert!(!exe.path().join("data").exists(), "niets aangemaakt");
    }

    #[test]
    fn marker_file_switches_to_data_folder() {
        for name in MARKERS {
            let (exe, app, local) = roots();
            std::fs::write(exe.path().join(name), "").unwrap();
            let r = data_root(exe.path(), app.path(), local.path());
            assert!(r.portable && !r.fallback, "{name}");
            let data = exe.path().join("data");
            assert_eq!(r.settings_dir, data);
            assert_eq!(r.webview_dir, Some(data.join("webview")));
            assert_eq!(r.tools_dir, data.join("tools"));
            assert!(data.is_dir());
            assert!(!data.join(".write-test.tmp").exists());
        }
    }

    #[test]
    fn marker_directory_does_not_count() {
        let (exe, app, local) = roots();
        std::fs::create_dir(exe.path().join("portable")).unwrap();
        assert!(!data_root(exe.path(), app.path(), local.path()).portable);
    }

    #[test]
    fn unusable_data_folder_falls_back_to_appdata() {
        let (exe, app, local) = roots();
        std::fs::write(exe.path().join("portable"), "").unwrap();
        // `data` is a file: the folder cannot be created.
        std::fs::write(exe.path().join("data"), "x").unwrap();
        let r = data_root(exe.path(), app.path(), local.path());
        assert!(!r.portable && r.fallback);
        assert_eq!(r.settings_dir, app.path().join("PgameLauncher"));
        assert_eq!(r.webview_dir, None);
        assert_eq!(r.data_dir, exe.path().join("data"));
    }
}
