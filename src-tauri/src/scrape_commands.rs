//! Tauri commands and background thread for the metadata scrapers.
//!
//! Events: `meta-changed` `{ gameId }` en `meta-progress` `{ done, total }`.

use crate::commands::{AppState, SharedState, blocking, lock, with_lib};
use crate::library::plain_media_name;
use crate::manifest::{self, GameManifest};
use crate::scrape::apply::{MEDIA_DIR, content_type_ok, host_allowed, media_dir_clean, sniff};
use crate::scrape::util::base64_encode;
use crate::scrape::worker::{self, MetaInfo, MetaUi, SearchResult, code_msg};
use crate::scrape::{Fetcher, ScrapeError};
use crate::settings;
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};

const IDLE_WAIT: Duration = Duration::from_secs(30);
/// Largest thumbnail that `meta_thumb` passes on.
pub const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ChangedPayload {
    game_id: i64,
}

#[derive(Serialize, Clone)]
struct ProgressPayload {
    done: usize,
    total: usize,
}

pub(crate) fn emit_changed(app: &AppHandle, game_id: i64) {
    let _ = app.emit("meta-changed", ChangedPayload { game_id });
}

struct AppMetaUi(AppHandle);

impl MetaUi for AppMetaUi {
    fn changed(&self, game_id: i64) {
        emit_changed(&self.0, game_id);
    }
    fn progress(&self, done: usize, total: usize) {
        let _ = self
            .0
            .emit("meta-progress", ProgressPayload { done, total });
    }
}

/// Starts the metadata worker: processes the queue one game at a time.
pub fn start(app: AppHandle, state: SharedState) {
    let ui = AppMetaUi(app);
    std::thread::Builder::new()
        .name("meta-worker".into())
        .spawn(move || {
            while !state.import.quitting.load(Ordering::SeqCst) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker::run_next(&state, &ui)
                }));
                match res {
                    Ok(true) => {}
                    Ok(false) => {
                        state.meta.wait_wake(IDLE_WAIT);
                    }
                    Err(_) => {
                        eprintln!("metadata-worker: interne fout, hervat");
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
            }
        })
        .expect("metadata-thread starten");
}

/// The shared fetcher for the opened (writable) library.
fn fetcher(state: &AppState) -> Result<Arc<dyn Fetcher>, String> {
    let root = with_lib(state, |lib| {
        if lib.read_only() {
            return Err(code_msg(&ScrapeError::ReadOnly));
        }
        Ok(lib.root().to_path_buf())
    })?;
    state.meta.fetcher_for(&root).map_err(|e| code_msg(&e))
}

/// Metadata state of several games in one call.
#[tauri::command]
pub async fn meta_states(
    state: State<'_, SharedState>,
    game_ids: Vec<i64>,
) -> Result<Vec<worker::MetaBrief>, String> {
    // At most the first 100 ids: the list asks for no more than that per screen.
    let game_ids: Vec<i64> = game_ids.into_iter().take(100).collect();
    blocking(&state, move |s| Ok(worker::briefs(s, &game_ids))).await
}

#[tauri::command]
pub async fn meta_status(state: State<'_, SharedState>, game_id: i64) -> Result<MetaInfo, String> {
    blocking(&state, move |s| {
        worker::status(s, game_id).map_err(|e| code_msg(&e))
    })
    .await
}

/// Searches all sources and returns the merged, ranked candidates and the errors per site.
#[tauri::command]
pub async fn meta_search(
    state: State<'_, SharedState>,
    game_id: i64,
    query: Option<String>,
) -> Result<SearchResult, String> {
    blocking(&state, move |s| {
        let f = fetcher(s)?;
        worker::search(s, f.as_ref(), game_id, query.as_deref()).map_err(|e| code_msg(&e))
    })
    .await
}

/// Links the game to a page (the URL must be from a supported site) and applies it.
#[tauri::command]
pub async fn meta_link(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    url: String,
) -> Result<crate::scrape::apply::ApplyReport, String> {
    let r = blocking(&state, move |s| {
        let f = fetcher(s)?;
        worker::link_url(s, f.as_ref(), game_id, &url)
    })
    .await;
    // Something may have changed even after a failed attempt (e.g. a partly downloaded cover).
    // `meta-changed` already reloads the list and the open game: no second reload round.
    emit_changed(&app, game_id);
    r
}

#[tauri::command]
pub async fn meta_unlink(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    site: String,
) -> Result<(), String> {
    blocking(&state, move |s| {
        worker::unlink(s, game_id, &site).map_err(|e| code_msg(&e))
    })
    .await?;
    emit_changed(&app, game_id);
    Ok(())
}

/// "Clear metadata": own images, unedited texts, version and links removed.
#[tauri::command]
pub async fn meta_clear(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
) -> Result<(), String> {
    let r = blocking(&state, move |s| {
        worker::clear_metadata(s, game_id).map_err(|e| code_msg(&e))
    })
    .await;
    emit_changed(&app, game_id);
    r
}

/// Puts the game in the queue: a linked game is refreshed, otherwise it is searched. This is a
/// refresh at the user's request: the page cache is skipped.
#[tauri::command]
pub async fn meta_refresh(state: State<'_, SharedState>, game_id: i64) -> Result<(), String> {
    blocking(&state, move |s| {
        let root = with_lib(s, |lib| {
            if lib.read_only() {
                Err(code_msg(&ScrapeError::ReadOnly))
            } else {
                Ok(lib.root().to_path_buf())
            }
        })?;
        s.meta.enqueue_fresh(&root, game_id);
        worker::sync_queue(s);
        Ok(())
    })
    .await
}

/// Stops "Fetch all": empties the queue (the game currently busy is still finished).
#[tauri::command]
pub async fn meta_scan_stop(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    blocking(&state, move |s| {
        worker::stop_scan(s);
        Ok(())
    })
    .await?;
    let _ = app.emit("meta-progress", ProgressPayload { done: 0, total: 0 });
    Ok(())
}

/// Puts every game without a linked source in the queue; returns the number of new jobs.
#[tauri::command]
pub async fn meta_scan_all(state: State<'_, SharedState>) -> Result<usize, String> {
    blocking(&state, move |s| {
        worker::scan_all(s).map_err(|e| code_msg(&e))
    })
    .await
}

/// "Supplement for all games": puts the games in the queue for the supplementary sources (with
/// progress, pausing and continuing after a restart). Never runs by itself; returns the number of
/// new jobs.
#[tauri::command]
pub async fn meta_enrich_all(state: State<'_, SharedState>) -> Result<usize, String> {
    blocking(&state, move |s| {
        worker::enrich_all(s).map_err(|e| code_msg(&e))
    })
    .await
}

/// Pauses the queue (a running game is still finished); stays so after a restart.
#[tauri::command]
pub async fn meta_enrich_pause(state: State<'_, SharedState>) -> Result<(), String> {
    blocking(&state, move |s| {
        worker::set_queue_paused(s, true);
        Ok(())
    })
    .await
}

/// Resumes the queue.
#[tauri::command]
pub async fn meta_enrich_resume(state: State<'_, SharedState>) -> Result<(), String> {
    blocking(&state, move |s| {
        worker::set_queue_paused(s, false);
        Ok(())
    })
    .await
}

/// State of the queue: number waiting, done, total and whether it is paused.
#[tauri::command]
pub async fn meta_queue_status(
    state: State<'_, SharedState>,
) -> Result<worker::QueueStatus, String> {
    blocking(&state, move |s| {
        worker::ensure_queue_loaded(s);
        Ok(s.meta.queue_status())
    })
    .await
}

/// Manual search at one source (even if it is off).
#[tauri::command]
pub async fn meta_search_site(
    state: State<'_, SharedState>,
    game_id: i64,
    site: String,
    query: Option<String>,
) -> Result<SearchResult, String> {
    blocking(&state, move |s| {
        let f = fetcher(s)?;
        worker::search_site(s, f.as_ref(), game_id, &site, query.as_deref())
            .map_err(|e| code_msg(&e))
    })
    .await
}

/// The F95 candidates of a game that already has a different main source (for the F95 notice).
#[tauri::command]
pub async fn meta_f95_candidates(
    state: State<'_, SharedState>,
    game_id: i64,
) -> Result<Vec<worker::RankedCandidate>, String> {
    blocking(&state, move |s| {
        worker::f95_candidates(s, game_id).map_err(|e| code_msg(&e))
    })
    .await
}

/// The "Test" button at a source: one cheap request (for SteamGridDB and Bangumi that checks the
/// key or token).
#[tauri::command]
pub async fn source_test(state: State<'_, SharedState>, site: String) -> Result<(), String> {
    blocking(&state, move |s| {
        let f = fetcher(s)?;
        worker::test_source(s, f.as_ref(), &site).map_err(|e| code_msg(&e))
    })
    .await
}

/// Own value for `description` (text), `tags` (list of text) or `developer` (text); the field goes
/// in `userEdited`. An empty value clears the field.
#[tauri::command]
pub async fn meta_set_field(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    field: String,
    value: serde_json::Value,
) -> Result<(), String> {
    blocking(&state, move |s| {
        worker::set_field(s, game_id, &field, &value).map_err(|e| code_msg(&e))
    })
    .await?;
    emit_changed(&app, game_id);
    Ok(())
}

/// Releases the field again for the scrapers (the current value stays until the next refresh).
#[tauri::command]
pub async fn meta_reset_field(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
    field: String,
) -> Result<(), String> {
    blocking(&state, move |s| {
        worker::reset_field(s, game_id, &field).map_err(|e| code_msg(&e))
    })
    .await?;
    emit_changed(&app, game_id);
    Ok(())
}

/// Turns automatic searching after an import on or off.
#[tauri::command]
pub async fn set_auto_metadata(state: State<'_, SharedState>, enabled: bool) -> Result<(), String> {
    blocking(&state, move |s| {
        crate::commands::update_settings(s, |st| st.auto_metadata = enabled)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
}

/// Cover and screenshots of a game as absolute paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaMedia {
    pub cover: Option<String>,
    pub screenshots: Vec<String>,
}

/// The media files from the manifest that really exist: only plain names directly in `_media\` of a
/// regular folder, and only regular files (no symlink/junction).
pub fn media_of(game_dir: &Path, m: &GameManifest) -> MetaMedia {
    let mut out = MetaMedia::default();
    let Some(media) = m.media.as_ref() else {
        return out;
    };
    if !media_dir_clean(game_dir) {
        return out;
    }
    let dir = game_dir.join(MEDIA_DIR);
    let existing = |n: &String| {
        let p = dir.join(n);
        let ok = plain_media_name(n)
            && std::fs::symlink_metadata(&p).is_ok_and(|md| {
                md.is_file() && !md.file_type().is_symlink() && !crate::attachments::is_reparse(&md)
            });
        ok.then(|| p.to_string_lossy().into_owned())
    };
    out.cover = media.cover.as_ref().and_then(existing);
    out.screenshots = media.screenshots.iter().filter_map(existing).collect();
    out
}

/// Does the asset protocol only allow these loose files (no folders, no patterns).
pub fn allow_assets(app: &AppHandle, paths: impl IntoIterator<Item = String>) {
    let scope = app.asset_protocol_scope();
    for p in paths {
        let _ = scope.allow_file(&p);
    }
}

/// Cover and screenshots of the game (for the UI via the asset protocol).
#[tauri::command]
pub async fn meta_media(
    app: AppHandle,
    state: State<'_, SharedState>,
    game_id: i64,
) -> Result<MetaMedia, String> {
    let media = blocking(&state, move |s| {
        with_lib(s, |lib| {
            let Some(dir) = lib.game_dir(game_id).map_err(|e| e.to_string())? else {
                return Ok(MetaMedia::default());
            };
            let m = manifest::read_manifest(&dir).map_err(|e| e.to_string())?;
            Ok(m.map(|m| media_of(&dir, &m)).unwrap_or_default())
        })
    })
    .await?;
    allow_assets(
        &app,
        media.cover.iter().chain(media.screenshots.iter()).cloned(),
    );
    Ok(media)
}

/// Fetches a thumbnail as a `data:` URL (at most 2 MB). Only http(s) URLs on a host from a source's
/// image list, with matching magic bytes and Content-Type.
pub fn thumb_data_url(fetcher: &dyn Fetcher, url: &str) -> Result<String, ScrapeError> {
    let hosts: Vec<&'static str> = worker::all_sources()
        .iter()
        .flat_map(|s| s.image_hosts().iter().copied())
        .collect();
    let https = reqwest::Url::parse(url).is_ok_and(|u| u.scheme() == "https");
    if !https || !host_allowed(url, &hosts) {
        return Err(ScrapeError::NotFound);
    }
    let (bytes, ct) = fetcher.get_bytes(url, MAX_THUMB_BYTES)?;
    if bytes.len() > MAX_THUMB_BYTES {
        return Err(ScrapeError::NotFound);
    }
    let ct = ct.split(';').next().unwrap_or("").trim().to_lowercase();
    let (_, mime) = sniff(&bytes).ok_or(ScrapeError::NotFound)?;
    if !content_type_ok(&ct, mime) {
        return Err(ScrapeError::NotFound);
    }
    Ok(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

/// Thumbnail of a search result, so the webview itself never loads external URLs.
#[tauri::command]
pub async fn meta_thumb(state: State<'_, SharedState>, url: String) -> Result<String, String> {
    blocking(&state, move |s| {
        let f = fetcher(s)?;
        thumb_data_url(f.as_ref(), &url).map_err(|e| code_msg(&e))
    })
    .await
}

/// After placing an import: the new games in the queue if `autoMetadata` is on.
pub fn enqueue_after_import(state: &AppState, game_ids: &[i64]) {
    if game_ids.is_empty() || !settings::load(&state.settings_dir).auto_metadata {
        return;
    }
    let root = lock(state).ok().and_then(|g| {
        g.as_ref()
            .filter(|l| !l.read_only())
            .map(|l| l.root().to_path_buf())
    });
    if let Some(root) = root {
        state.meta.enqueue(&root, game_ids);
        worker::sync_queue(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Media;
    use crate::model::Engine;
    use std::sync::Mutex;

    const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

    struct Fake {
        body: Vec<u8>,
        ct: &'static str,
        calls: Mutex<usize>,
    }

    impl Fetcher for Fake {
        fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
            Err(ScrapeError::NotFound)
        }
        fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            *self.calls.lock().unwrap() += 1;
            Ok((self.body.clone(), self.ct.to_string()))
        }
    }

    fn fake(body: &[u8], ct: &'static str) -> Fake {
        Fake {
            body: body.to_vec(),
            ct,
            calls: Mutex::new(0),
        }
    }

    #[test]
    fn thumb_ok_for_allowed_host() {
        let f = fake(&PNG, "image/png");
        let u = thumb_data_url(&f, "https://kimochi.info/x.png").unwrap();
        assert!(u.starts_with("data:image/png;base64,iVBORw0KGgo"));
    }

    #[test]
    fn thumb_ok_for_avif_from_f95_attachments() {
        let mut avif = vec![0, 0, 0, 0x18];
        avif.extend_from_slice(b"ftypavif\0\0\0\0mif1avif");
        let f = fake(&avif, "image/avif");
        let u = thumb_data_url(&f, "https://attachments.f95zone.to/2024/09/x.jpg").unwrap();
        assert!(u.starts_with("data:image/avif;base64,"));
    }

    #[test]
    fn thumb_rejects_unknown_host_without_fetching() {
        let f = fake(&PNG, "image/png");
        assert!(thumb_data_url(&f, "https://evil.example/x.png").is_err());
        assert!(thumb_data_url(&f, "http://localhost/x.png").is_err());
        assert!(thumb_data_url(&f, "http://kimochi.info/x.png").is_err());
        assert!(thumb_data_url(&f, "file:///c:/x.png").is_err());
        assert_eq!(*f.calls.lock().unwrap(), 0);
    }

    #[test]
    fn thumb_rejects_bad_content() {
        assert!(thumb_data_url(&fake(b"<html>", "image/png"), "https://kimochi.info/x").is_err());
        assert!(thumb_data_url(&fake(&PNG, "text/html"), "https://kimochi.info/x").is_err());
        let big = [&PNG[..], &vec![0u8; MAX_THUMB_BYTES][..]].concat();
        assert!(thumb_data_url(&fake(&big, "image/png"), "https://kimochi.info/x").is_err());
    }

    #[test]
    fn media_of_lists_only_existing_plain_files() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("G");
        std::fs::create_dir_all(dir.join(MEDIA_DIR)).unwrap();
        std::fs::write(dir.join(MEDIA_DIR).join("cover-1.png"), PNG).unwrap();
        std::fs::write(dir.join(MEDIA_DIR).join("shot-01-1.png"), PNG).unwrap();
        std::fs::write(dir.join("secret.png"), PNG).unwrap();
        let json = crate::fixtures::game_json("G", "G", "1.0", Engine::Unknown);
        let mut m: GameManifest = serde_json::from_str(&json).unwrap();
        m.media = Some(Media {
            cover: Some("cover-1.png".into()),
            screenshots: vec![
                "shot-01-1.png".into(),
                "missing.png".into(),
                "..\\secret.png".into(),
                "../secret.png".into(),
            ],
            ..Default::default()
        });
        let out = media_of(&dir, &m);
        assert!(out.cover.as_deref().unwrap().ends_with("cover-1.png"));
        assert_eq!(out.screenshots.len(), 1);
        assert!(out.screenshots[0].ends_with("shot-01-1.png"));
        m.media = None;
        assert_eq!(media_of(&dir, &m), MetaMedia::default());
    }
}
