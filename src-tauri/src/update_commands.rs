//! Tauri commands and background thread for the update check.
//!
//! Events: `update-check-progress` `{ done, total }` and `meta-changed` per changed game.

use crate::commands::{AppState, SharedState, blocking, lock, with_lib};
use crate::manifest::GameManifest;
use crate::scrape::model::Role;
use crate::scrape::worker::{self, code_msg};
use crate::scrape::{Fetcher, ScrapeError};
use crate::updates::f95check::CheckerRouter;
use crate::updates::run::{CheckReport, CheckUi, read_state, run_check_with};
use crate::updates::schedule::{POLL_SECS, should_run};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

/// Wait after starting the app before the first daily check can start.
const START_DELAY: Duration = Duration::from_secs(60);

#[derive(Serialize, Clone)]
struct ProgressPayload {
    done: usize,
    total: usize,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckStatus {
    pub last_run: Option<i64>,
    pub running: bool,
    /// Number of games with an update label at this moment.
    pub last_updates: usize,
    /// Short notices from the last run (e.g. "open the F95 window").
    pub last_errors: Vec<String>,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

struct AppCheckUi {
    app: AppHandle,
    state: SharedState,
}

impl CheckUi for AppCheckUi {
    fn progress(&self, done: usize, total: usize) {
        let _ = self
            .app
            .emit("update-check-progress", ProgressPayload { done, total });
    }
    fn changed(&self, game_id: i64) {
        crate::scrape_commands::emit_changed(&self.app, game_id);
    }
    fn refresh(&self, root: &Path, game_id: i64) {
        // Without an F95 login the thread page would only give an error status on the game.
        if !worker::f95_enabled(&self.state) {
            return;
        }
        self.state.meta.enqueue_fresh(root, game_id);
        worker::sync_queue(&self.state);
    }
    fn notify(&self, count: usize) {
        let (title, body) = crate::updates::run::notify_texts(count);
        crate::background::notify(&self.app, &title, &body);
    }
}

/// `checker.php` over plain HTTP (without login), everything else via the regular fetcher.
fn check_fetcher(state: &AppState) -> Result<Arc<dyn Fetcher>, String> {
    let root = with_lib(state, |lib| {
        if lib.read_only() {
            return Err(code_msg(&ScrapeError::ReadOnly));
        }
        Ok(lib.root().to_path_buf())
    })?;
    let rest = state.meta.fetcher_for(&root).map_err(|e| code_msg(&e))?;
    let http = state.updates.checker_http()?;
    Ok(Arc::new(CheckerRouter::new(http, rest)))
}

fn run_now(app: &AppHandle, state: &SharedState) -> Result<CheckReport, String> {
    let f = check_fetcher(state)?;
    let ui = AppCheckUi {
        app: app.clone(),
        state: state.clone(),
    };
    let r = run_check_with(state, f.as_ref(), unix_now(), &ui);
    let _ = app.emit(
        "update-check-progress",
        ProgressPayload { done: 0, total: 0 },
    );
    r
}

/// "Check now": returns `[BUSY]` if a check is already running.
#[tauri::command]
pub async fn update_check_now(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<CheckReport, String> {
    let shared = state.inner().clone();
    blocking(&state, move |_| run_now(&app, &shared)).await
}

#[tauri::command]
pub async fn update_check_status(
    state: State<'_, SharedState>,
) -> Result<UpdateCheckStatus, String> {
    blocking(&state, move |s| {
        let guard = lock(s)?;
        let (last_run, last_updates, last_errors) = match guard.as_ref() {
            Some(lib) => {
                let f = read_state(lib.root());
                (
                    f.last_run,
                    lib.games()
                        .map(|g| g.iter().filter(|g| g.update.is_some()).count())
                        .unwrap_or(0),
                    f.last_errors,
                )
            }
            None => (None, 0, Vec::new()),
        };
        Ok(UpdateCheckStatus {
            last_run,
            running: s.updates.running.load(Ordering::SeqCst),
            last_updates,
            last_errors,
        })
    })
    .await
}

/// Waits `total`, but stops earlier if the app shuts down. Returns `false` on shutdown.
fn wait_unless_quitting(state: &AppState, total: Duration) -> bool {
    let step = Duration::from_secs(5);
    let mut waited = Duration::ZERO;
    while waited < total {
        if state.import.quitting.load(Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(step);
        waited += step;
    }
    !state.import.quitting.load(Ordering::SeqCst)
}

/// Starts the daily check: first wait a bit, then every 10 minutes see whether the last run was 24
/// hours or more ago.
pub fn start(app: AppHandle, state: SharedState) {
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            if !wait_unless_quitting(&state, START_DELAY) {
                return;
            }
            loop {
                if should_run(&state, unix_now()) {
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run_now(&app, &state)
                    }));
                    match res {
                        Ok(Ok(_)) | Ok(Err(_)) => {}
                        Err(_) => eprintln!("updatecontrole: interne fout, hervat"),
                    }
                }
                if !wait_unless_quitting(&state, Duration::from_secs(POLL_SECS)) {
                    return;
                }
            }
        })
        .expect("updatecontrole-thread starten");
}

/// How long an opened download page is remembered as a "hint" (in memory only).
pub const HINT_TTL_SECS: i64 = 24 * 3600;

/// The most recently opened download page of a main site: for the choice with a dropped archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadHint {
    pub game_id: i64,
    pub at: i64,
    /// The library in which the hint was set; a game id only applies within one library.
    pub root: std::path::PathBuf,
}

/// The game of the hint if it is less than 24 hours old.
pub fn hint_game(state: &AppState, now: i64) -> Option<i64> {
    let root = with_lib(state, |lib| Ok(lib.root().to_path_buf())).ok()?;
    let guard = state
        .download_hint
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    guard
        .as_ref()
        .filter(|h| h.root == root && now - h.at >= 0 && now - h.at < HINT_TTL_SECS)
        .map(|h| h.game_id)
}

/// The https URL of `site` from the game's sources; only if the host belongs to that source.
fn source_url(m: &GameManifest, site: &str) -> Result<String, String> {
    let link = m
        .sources
        .iter()
        .find(|s| s.site == site)
        .ok_or_else(|| crate::i18n::tr("scrape.unknown_site", &[("site", site)]))?;
    if !link.url.starts_with("https://") {
        return Err(crate::i18n::tr("scrape.url_https", &[]));
    }
    let owned = crate::scrape::registry_all(&crate::settings::Settings::default())
        .iter()
        .any(|s| s.id() == site && s.owns_url(&link.url));
    if !owned {
        return Err(crate::i18n::tr("scrape.url_unknown", &[]));
    }
    Ok(link.url.clone())
}

/// Opens the source page via `opener` and remembers the hint for a main site.
pub fn open_source_with(
    state: &AppState,
    game_id: i64,
    site: &str,
    now: i64,
    opener: &dyn Fn(&str) -> Result<(), String>,
) -> Result<(), String> {
    let (manifest, root) = with_lib(state, |lib| {
        let m = lib
            .manifest_of(game_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| crate::i18n::tr("scrape.game_not_found", &[]))?;
        Ok((m, lib.root().to_path_buf()))
    })?;
    let url = source_url(&manifest, site)?;
    opener(&url)?;
    if Role::of_site(site) == Role::Main {
        *state
            .download_hint
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(DownloadHint {
            game_id,
            at: now,
            root,
        });
    }
    Ok(())
}

/// Opens the page of a linked source in the default browser. The URL comes from `game.json`.
#[tauri::command]
pub async fn open_source_page(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    site: String,
) -> Result<(), String> {
    blocking(&state, move |s| {
        open_source_with(s, game_id, &site, unix_now(), &|url| {
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| e.to_string())
        })
    })
    .await
}

/// The game whose download page was opened less than 24 hours ago.
#[tauri::command]
pub fn download_hint(state: State<'_, SharedState>) -> Option<i64> {
    hint_game(&state, unix_now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::game_json;
    use crate::library::Library;
    use crate::manifest::{self, SourceLink};
    use crate::model::Engine;
    use std::cell::RefCell;
    use std::fs;

    fn link(site: &str, url: &str) -> SourceLink {
        SourceLink {
            site: site.into(),
            url: url.into(),
            fetched_at: None,
            version: None,
            baseline_version: None,
        }
    }

    fn lab(sources: Vec<SourceLink>) -> (tempfile::TempDir, AppState, i64) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("common").join("G");
        fs::create_dir_all(dir.join("v1")).unwrap();
        fs::write(dir.join("v1").join("Game.exe"), b"x").unwrap();
        let mut m: GameManifest =
            serde_json::from_str(&game_json("G", "G", "v1", Engine::Unknown)).unwrap();
        m.sources = sources;
        fs::write(dir.join("game.json"), manifest::to_json(&m)).unwrap();
        let mut lib = Library::open(d.path(), "pc-a").unwrap();
        lib.rescan().unwrap();
        let id = lib.games().unwrap()[0].id;
        let state = AppState::new(d.path().join("cfg"), Some(lib), None);
        (d, state, id)
    }

    #[test]
    fn open_source_page_rejects_unknown_site_and_foreign_host() {
        let (_d, state, id) = lab(vec![
            link("f95", "https://evil.example.com/threads/g.1/"),
            link("otomi", "http://otomi-games.com/g/"),
            link("ryuu", "https://ryuugames.com/g/"),
        ]);
        let opened = RefCell::new(Vec::<String>::new());
        let opener = |u: &str| {
            opened.borrow_mut().push(u.to_string());
            Ok(())
        };
        // Site without link, foreign host and http: all an error, nothing opened.
        for site in ["kimochi", "f95", "otomi", "nonsense"] {
            assert!(
                open_source_with(&state, id, site, 100, &opener).is_err(),
                "{site}"
            );
        }
        assert!(opened.borrow().is_empty());
        assert_eq!(hint_game(&state, 100), None);
        assert!(open_source_with(&state, id + 99, "ryuu", 100, &opener).is_err());
        // A good link opens and sets the hint.
        open_source_with(&state, id, "ryuu", 100, &opener).unwrap();
        assert_eq!(
            *opened.borrow(),
            vec!["https://ryuugames.com/g/".to_string()]
        );
        assert_eq!(hint_game(&state, 100), Some(id));
    }

    #[test]
    fn supplementary_site_sets_no_hint() {
        let (_d, state, id) = lab(vec![link("vndb", "https://vndb.org/v123")]);
        open_source_with(&state, id, "vndb", 100, &|_| Ok(())).unwrap();
        assert_eq!(hint_game(&state, 100), None);
    }

    #[test]
    fn hint_expires_after_24h() {
        let (_d, state, id) = lab(vec![link("ryuu", "https://ryuugames.com/g/")]);
        open_source_with(&state, id, "ryuu", 1000, &|_| Ok(())).unwrap();
        assert_eq!(hint_game(&state, 1000 + HINT_TTL_SECS - 1), Some(id));
        assert_eq!(hint_game(&state, 1000 + HINT_TTL_SECS), None);
    }

    #[test]
    fn hint_is_tied_to_the_library() {
        let (_d, state, id) = lab(vec![link("ryuu", "https://ryuugames.com/g/")]);
        open_source_with(&state, id, "ryuu", 1000, &|_| Ok(())).unwrap();
        assert_eq!(hint_game(&state, 1001), Some(id));
        // A different library: the same game id there belongs to a different game.
        let d2 = tempfile::tempdir().unwrap();
        let other = Library::open(d2.path(), "pc-a").unwrap();
        *crate::commands::lock(&state).unwrap() = Some(other);
        assert_eq!(hint_game(&state, 1001), None);
    }
}
