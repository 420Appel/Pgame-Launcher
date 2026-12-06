//! Applying fetched metadata to `game.json` and `common\<game>\_media\`.
//!
//! Order: first download images under a new unique name, then one
//! `edit_manifest_with` (text fields, sources, media, `latestVersion`, `metaStatus`), and only
//! then clean up the own, replaced media files. A failed download leaves the old
//! image in place; the text is then applied anyway. User-edited fields
//! (`userEdited`) are always left alone.

use super::fetch::{Fetcher, MAX_IMAGE_BYTES};
use super::merge::merge;
use super::model::{Role, ScrapeError, ScrapedMeta};
use super::util::{lib_err, now};
use super::worker::preference;
use crate::attachments::{ancestors_clean_dir, is_reparse};
use crate::fsops::{is_within, safe_rename, write_atomic_bytes};
use crate::library::{Library, edit_manifest_with, plain_media_name};
use crate::manifest::{self, GameManifest, Media};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MEDIA_DIR: &str = "_media";
pub const MAX_SCREENSHOTS: usize = 12;
/// At most this many different screenshot URLs are tried (misses count too).
const MAX_SCREENSHOT_ATTEMPTS: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReport {
    pub cover_saved: bool,
    pub screenshots_saved: usize,
    /// Downloads that failed or yielded an invalid image.
    pub images_failed: usize,
    /// Image URLs whose host is not on the site's list.
    pub images_skipped: usize,
    /// Text fields (`description`, `tags`, `developer`) that have now been updated.
    pub fields_set: Vec<String>,
    /// Fields the user edited themselves and that were therefore not touched.
    pub kept_user_edited: Vec<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
}

/// Files written by `download_media` (names relative to `_media\`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadedMedia {
    pub cover: Option<String>,
    /// Source URL of `cover` (only if it has been downloaded now).
    pub cover_url: Option<String>,
    pub screenshots: Vec<String>,
    /// Source URLs of the downloaded `screenshots`, same order.
    pub screenshot_urls: Vec<String>,
    pub logo: Option<String>,
    pub logo_url: Option<String>,
    pub hero: Option<String>,
    pub hero_url: Option<String>,
    pub failed: usize,
    pub skipped: usize,
}

fn millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Checks before anything is written: library not read-only, `game_dir` is a
/// game folder directly under `common\`, and `game.json` is present and readable.
pub fn prepare(lib: &Library, game_dir: &Path) -> Result<(), ScrapeError> {
    if lib.read_only() {
        return Err(ScrapeError::ReadOnly);
    }
    let common = lib.root().join("common");
    if !is_within(game_dir, &common) || is_within(&common, game_dir) {
        return Err(ScrapeError::Library(game_dir.display().to_string()));
    }
    // No junction/symlink between library and `_media`: writing would then land outside the library.
    let real_dir = |p: &Path| {
        std::fs::symlink_metadata(p)
            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m))
    };
    if !real_dir(game_dir)
        || !ancestors_clean_dir(game_dir, lib.root())
        || !media_dir_clean(game_dir)
    {
        return Err(ScrapeError::Library(game_dir.display().to_string()));
    }
    clean_stale_parts(game_dir);
    match manifest::read_manifest(game_dir) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(ScrapeError::Library(crate::i18n::tr(
            "lib.manifest_missing",
            &[],
        ))),
        Err(e) => Err(lib_err(e)),
    }
}

/// An own `.dl-*.part` must be this old before `prepare` cleans it up.
const STALE_PART_AGE: Duration = Duration::from_secs(3600);

/// Deletes own leftovers of aborted downloads (`.dl-<ms>-<n>.part`, regular files,
/// older than an hour) from `_media`. Other files always stay.
fn clean_stale_parts(game_dir: &Path) {
    if !media_dir_clean(game_dir) {
        return;
    }
    let dir = game_dir.join(MEDIA_DIR);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // `.dl-<ms>-<n>.part` and the temporary files of `write_atomic_bytes` derived from it
        // (`..dl-….part.tmp.<pid>-….tmp`).
        let ours = (name.starts_with(".dl-") || name.starts_with("..dl-"))
            && (name.ends_with(".part") || name.ends_with(".tmp"));
        if !(ours && plain_media_name(&name)) {
            continue;
        }
        let Ok(md) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        let old = md
            .modified()
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > STALE_PART_AGE);
        if md.is_file() && !md.file_type().is_symlink() && !is_reparse(&md) && old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// `_media` is missing or is a regular folder (no symlink/junction).
pub(crate) fn media_dir_clean(game_dir: &Path) -> bool {
    match std::fs::symlink_metadata(game_dir.join(MEDIA_DIR)) {
        Ok(m) => m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Creates `_media`, but never the game folder itself: a game that has been renamed or moved in the meantime
/// must not come back as an empty ghost folder (`create_dir`, not `create_dir_all`).
pub(crate) fn ensure_media_dir(game_dir: &Path, media_dir: &Path) -> std::io::Result<()> {
    if !std::fs::metadata(game_dir).is_ok_and(|m| m.is_dir()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "game folder missing",
        ));
    }
    match std::fs::create_dir(media_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        r => r,
    }
}

/// Kind of image according to the first bytes: `(extension, mime)`.
pub(crate) fn sniff(b: &[u8]) -> Option<(&'static str, &'static str)> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(("png", "image/png"))
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else if is_avif(b) {
        Some(("avif", "image/avif"))
    } else {
        None
    }
}

/// AVIF: ISO-BMFF `ftyp` box with major brand `avif`/`avis`, or listing those brands as compatible.
fn is_avif(b: &[u8]) -> bool {
    if b.len() < 16 || &b[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    // Box size is wrong or does not fit in the bytes: use only the leading bytes.
    let end = if size >= 16 {
        size.min(b.len())
    } else {
        b.len().min(64)
    };
    let is_brand = |x: &[u8]| x == b"avif" || x == b"avis";
    if is_brand(&b[8..12]) {
        return true;
    }
    // b[12..16] is the minor version; the 4-byte compatible brands follow.
    b[16..end].as_chunks::<4>().0.iter().any(|c| is_brand(c))
}

/// Does the Content-Type fit the `mime` (determined via magic bytes)? The magic bytes are the real
/// check; some hosts send a generic Content-Type.
pub(crate) fn content_type_ok(ct: &str, mime: &str) -> bool {
    ct == mime
        || (mime == "image/jpeg" && ct == "image/jpg")
        || matches!(ct, "application/octet-stream" | "binary/octet-stream")
}

/// Is `url` http(s) with a host that is literally on the list?
pub(crate) fn host_allowed(url: &str, allow_hosts: &[&str]) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    u.host_str()
        .is_some_and(|h| allow_hosts.iter().any(|a| a.eq_ignore_ascii_case(h)))
}

enum ImageOutcome {
    Saved(String),
    Skipped,
    Failed,
}

/// Writes `bytes` under a new name `<stem>-<ms>[-n].<ext>`: first to an own
/// temporary file, then rename without replacing. On a collision another name follows;
/// an existing file is never overwritten.
fn write_new_file(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> std::io::Result<String> {
    // Time plus a process counter: two simultaneous downloads in the same millisecond would
    // otherwise get the same name after each other's cleanup (and one would clean up the other's file).
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1000;
    let ms = format!("{}{:03}", millis(), seq);
    let mut n = 0u32;
    let tmp = loop {
        let t = dir.join(format!(".dl-{ms}-{n}.part"));
        if !t.exists() {
            break t;
        }
        n += 1;
    };
    write_atomic_bytes(&tmp, bytes)?;
    let mut k = 0u32;
    loop {
        let name = if k == 0 {
            format!("{stem}-{ms}.{ext}")
        } else {
            format!("{stem}-{ms}-{k}.{ext}")
        };
        match safe_rename(&tmp, &dir.join(&name)) {
            Ok(()) => return Ok(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && k < 1000 => k += 1,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
}

fn fetch_image(
    fetcher: &dyn Fetcher,
    media_dir: &Path,
    stem: &str,
    url: &str,
    allow_hosts: &[&str],
) -> ImageOutcome {
    if !host_allowed(url, allow_hosts) {
        return ImageOutcome::Skipped;
    }
    let Ok((bytes, content_type)) = fetcher.get_bytes(url, MAX_IMAGE_BYTES) else {
        return ImageOutcome::Failed;
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return ImageOutcome::Failed;
    }
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let Some((ext, mime)) = sniff(&bytes) else {
        return ImageOutcome::Failed;
    };
    if !content_type_ok(&ct, mime) {
        return ImageOutcome::Failed;
    }
    match write_new_file(media_dir, stem, ext, &bytes) {
        Ok(name) => ImageOutcome::Saved(name),
        Err(_) => ImageOutcome::Failed,
    }
}

/// Downloads cover and screenshots of `meta` to `<game_dir>\_media\` under new names.
/// Does not touch `game.json` or existing files; call `prepare` first. Failed or
/// disallowed images are counted, never fatal.
pub fn download_media(
    game_dir: &Path,
    meta: &ScrapedMeta,
    fetcher: &dyn Fetcher,
    allow_hosts: &[&str],
) -> DownloadedMedia {
    download_media_reusing(game_dir, meta, fetcher, allow_hosts, &Media::default())
}

/// Is `name` an own, regular media file that is actually there now?
pub(crate) fn own_media_file_exists(game_dir: &Path, name: &str) -> bool {
    plain_media_name(name)
        && media_dir_clean(game_dir)
        && std::fs::symlink_metadata(game_dir.join(MEDIA_DIR).join(name))
            .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && !is_reparse(&m))
}

/// The screenshot URLs `download_media` would try: unique, host allowed, at most 12.
fn planned_screenshots<'a>(meta: &'a ScrapedMeta, allow_hosts: &[&str]) -> Vec<&'a str> {
    let mut seen: Vec<&str> = Vec::new();
    for u in &meta.screenshots {
        if seen.len() >= MAX_SCREENSHOTS {
            break;
        }
        if host_allowed(u, allow_hosts) && !seen.contains(&u.as_str()) {
            seen.push(u);
        }
    }
    seen
}

/// Like `download_media`, but skips a cover or screenshot set that according to `prev` (the
/// current `media` from `game.json`) already has the same source URLs and files present.
/// A skipped part does not appear in the result (the manifest keeps the
/// old file) and does not count as failed.
pub fn download_media_reusing(
    game_dir: &Path,
    meta: &ScrapedMeta,
    fetcher: &dyn Fetcher,
    allow_hosts: &[&str],
    prev: &Media,
) -> DownloadedMedia {
    let mut out = DownloadedMedia::default();
    let planned = planned_screenshots(meta, allow_hosts);
    // Without a (usable) cover from the site, the first screenshot serves as cover.
    let fallback_cover: Option<String> = planned.first().map(|u| u.to_string());
    let prev_cover_ok = prev
        .cover
        .as_deref()
        .is_some_and(|n| own_media_file_exists(game_dir, n));
    let cover_same = prev_cover_ok
        && match meta.cover.as_deref() {
            Some(u) => prev.cover_url.as_deref() == Some(u),
            None => {
                fallback_cover.is_some() && prev.cover_url.as_deref() == fallback_cover.as_deref()
            }
        };
    let same = |url: &Option<String>, prev_url: &Option<String>, prev_name: &Option<String>| {
        url.as_deref().is_some_and(|u| {
            prev_url.as_deref() == Some(u)
                && prev_name
                    .as_deref()
                    .is_some_and(|n| own_media_file_exists(game_dir, n))
        })
    };
    let logo_same = same(&meta.logo, &prev.logo_url, &prev.logo);
    let hero_same = same(&meta.hero, &prev.hero_url, &prev.hero);
    let shots_same = !planned.is_empty()
        && prev
            .screenshot_urls
            .iter()
            .map(String::as_str)
            .eq(planned.iter().copied())
        && prev.screenshots.len() == planned.len()
        && prev
            .screenshots
            .iter()
            .all(|n| own_media_file_exists(game_dir, n));
    let meta = &ScrapedMeta {
        cover: meta.cover.clone().filter(|_| !cover_same),
        logo: meta.logo.clone().filter(|_| !logo_same),
        hero: meta.hero.clone().filter(|_| !hero_same),
        screenshots: if shots_same {
            Vec::new()
        } else {
            meta.screenshots.clone()
        },
        ..meta.clone()
    };
    let media_dir = game_dir.join(MEDIA_DIR);
    let wants_any = meta.cover.is_some()
        || (!cover_same && fallback_cover.is_some())
        || meta.logo.is_some()
        || meta.hero.is_some()
        || !meta.screenshots.is_empty();
    if wants_any && ensure_media_dir(game_dir, &media_dir).is_err() {
        out.failed = meta.cover.iter().count()
            + meta.logo.iter().count()
            + meta.hero.iter().count()
            + meta.screenshots.len();
        return out;
    }
    let count = |o: ImageOutcome, out: &mut DownloadedMedia| match o {
        ImageOutcome::Saved(n) => Some(n),
        ImageOutcome::Skipped => {
            out.skipped += 1;
            None
        }
        ImageOutcome::Failed => {
            out.failed += 1;
            None
        }
    };
    if let Some(url) = &meta.cover {
        let o = fetch_image(fetcher, &media_dir, "cover", url, allow_hosts);
        out.cover = count(o, &mut out);
        if out.cover.is_some() {
            out.cover_url = Some(url.clone());
        }
    }
    if let Some(url) = &meta.logo {
        let o = fetch_image(fetcher, &media_dir, "logo", url, allow_hosts);
        out.logo = count(o, &mut out);
        if out.logo.is_some() {
            out.logo_url = Some(url.clone());
        }
    }
    if let Some(url) = &meta.hero {
        let o = fetch_image(fetcher, &media_dir, "hero", url, allow_hosts);
        out.hero = count(o, &mut out);
        if out.hero.is_some() {
            out.hero_url = Some(url.clone());
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut attempts = 0;
    for url in &meta.screenshots {
        if out.screenshots.len() >= MAX_SCREENSHOTS || attempts >= MAX_SCREENSHOT_ATTEMPTS {
            break;
        }
        if seen.contains(&url.as_str()) {
            continue;
        }
        seen.push(url);
        attempts += 1;
        let stem = format!("shot-{:02}", out.screenshots.len() + 1);
        let o = fetch_image(fetcher, &media_dir, &stem, url, allow_hosts);
        if let Some(n) = count(o, &mut out) {
            out.screenshots.push(n);
            out.screenshot_urls.push(url.clone());
        }
    }
    // No cover obtained: a copy of the first screenshot (without a new request).
    if out.cover.is_none() && !cover_same {
        let first = match (out.screenshots.first(), out.screenshot_urls.first()) {
            (Some(n), Some(u)) => Some((n.clone(), u.clone())),
            _ if shots_same => prev
                .screenshots
                .first()
                .cloned()
                .zip(prev.screenshot_urls.first().cloned()),
            _ => None,
        };
        if let Some((name, url)) =
            first.filter(|(_, u)| fallback_cover.as_deref() == Some(u.as_str()))
            && let Some(copy) = copy_as_cover(&media_dir, &name)
        {
            out.cover = Some(copy);
            out.cover_url = Some(url);
        }
    }
    out
}

/// Copies the own media file `name` to a new `cover-…` file (same extension).
fn copy_as_cover(media_dir: &Path, name: &str) -> Option<String> {
    if !plain_media_name(name) {
        return None;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e)?;
    let p = media_dir.join(name);
    let md = std::fs::symlink_metadata(&p).ok()?;
    if !md.is_file() || md.file_type().is_symlink() || is_reparse(&md) {
        return None;
    }
    let bytes = std::fs::read(&p).ok()?;
    let (sniffed, _) = sniff(&bytes)?;
    if sniffed != ext {
        return None;
    }
    write_new_file(media_dir, "cover", sniffed, &bytes).ok()
}

/// Deletes `_media` files written by us (regular file names only).
pub(crate) fn remove_own_media(game_dir: &Path, names: &[String]) {
    let media_dir = game_dir.join(MEDIA_DIR);
    for n in names {
        if !plain_media_name(n) {
            continue;
        }
        let p: PathBuf = media_dir.join(n);
        let plain_file = std::fs::symlink_metadata(&p)
            .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && !is_reparse(&m));
        if media_dir_clean(game_dir) && is_within(&p, &media_dir) && plain_file {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// A usable version text: optional `v`, starts with a digit, only letters, digits
/// and `. _ -`, at most 32 characters.
pub fn parse_latest_version(s: &str) -> Option<String> {
    let t = s.trim();
    let t = t.strip_prefix(['v', 'V']).map(str::trim_start).unwrap_or(t);
    let ok = !t.is_empty()
        && t.chars().count() <= 32
        && t.starts_with(|c: char| c.is_ascii_digit())
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    ok.then(|| t.to_string())
}

/// The version of a source site as stored in `SourceLink.version`: a neatly
/// comparable version (without `v`), otherwise the raw text (at most 64 characters, shortened and
/// trimmed). Empty is `None`. Both the scraper and the update check use this, so that the same
/// version is never stored in two spellings.
pub fn normalize_site_version(v: &str) -> Option<String> {
    parse_latest_version(v).or_else(|| {
        let t: String = v.trim().chars().take(64).collect();
        let t = t.trim_end().to_string();
        (!t.is_empty()).then_some(t)
    })
}

/// Sets `latestVersion` from the sources: the version of the preferred site that names one. Without
/// sources (or without a version on a source) there is no `latestVersion` and thus no update notice.
pub fn recompute_latest(m: &mut GameManifest) {
    m.latest_version = m
        .sources
        .iter()
        .filter(|s| s.version.is_some() && Role::of_site(&s.site) == Role::Main)
        .min_by_key(|s| preference(&s.site))
        .and_then(|s| s.version.clone());
}

/// Writes `meta` and the downloaded media into `game.json` (one change) and then cleans up the
/// replaced own media files. If writing fails, the just-downloaded
/// files are deleted and everything stays as it was.
pub fn commit(
    lib: &Library,
    game_dir: &Path,
    meta: &ScrapedMeta,
    dl: &DownloadedMedia,
) -> Result<ApplyReport, ScrapeError> {
    let fresh: Vec<String> = dl
        .cover
        .iter()
        .chain(&dl.logo)
        .chain(&dl.hero)
        .chain(&dl.screenshots)
        .cloned()
        .collect();
    if let Err(e) = prepare(lib, game_dir) {
        remove_own_media(game_dir, &fresh);
        return Err(e);
    }
    let checked_at = now();
    let outcome = edit_manifest_with(game_dir, |m| merge(m, meta, dl, checked_at));
    match outcome {
        Ok(o) => {
            // The replaced files were in the manifest: own files, no journal needed.
            remove_own_media(game_dir, &o.superseded);
            let _ = lib.sync_cover(game_dir);
            Ok(o.report)
        }
        Err(e) => {
            remove_own_media(game_dir, &fresh);
            Err(lib_err(e))
        }
    }
}

/// Everything in one: check, download, record. `allow_hosts` is
/// `Source::image_hosts()` of the site `meta` comes from.
pub fn apply(
    lib: &Library,
    game_dir: &Path,
    meta: &ScrapedMeta,
    fetcher: &dyn Fetcher,
    allow_hosts: &[&str],
) -> Result<ApplyReport, ScrapeError> {
    prepare(lib, game_dir)?;
    let dl = download_media(game_dir, meta, fetcher, allow_hosts);
    commit(lib, game_dir, meta, &dl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::game_json;
    use crate::library::update_available;
    use crate::manifest::MetaState;
    use crate::model::Engine;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Mutex;

    const HOSTS: &[&str] = &["img.test"];

    fn png() -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(b"fake-png-body");
        v
    }
    fn jpg() -> Vec<u8> {
        vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]
    }
    fn webp() -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&[4, 0, 0, 0]);
        v.extend_from_slice(b"WEBPVP8 ");
        v
    }

    #[derive(Default)]
    struct Fake {
        images: Mutex<HashMap<String, (Vec<u8>, String)>>,
        calls: Mutex<Vec<String>>,
    }
    impl Fake {
        fn with(items: &[(&str, Vec<u8>, &str)]) -> Fake {
            let f = Fake::default();
            for (u, b, ct) in items {
                f.images
                    .lock()
                    .unwrap()
                    .insert(u.to_string(), (b.clone(), ct.to_string()));
            }
            f
        }
    }
    impl Fetcher for Fake {
        fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
            Err(ScrapeError::NotFound)
        }
        fn get_bytes(&self, url: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            self.calls.lock().unwrap().push(url.to_string());
            self.images
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .ok_or(ScrapeError::NotFound)
        }
    }

    struct Env {
        _d: tempfile::TempDir,
        lib: Library,
        dir: PathBuf,
    }

    fn env_host(host: &str) -> Env {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("common").join("Test Game");
        fs::create_dir_all(dir.join("1.0")).unwrap();
        fs::write(dir.join("1.0").join("Game.exe"), b"x").unwrap();
        fs::write(
            dir.join("game.json"),
            game_json("id-1", "Test Game", "1.0", Engine::Unknown),
        )
        .unwrap();
        let mut lib = Library::open(d.path(), host).unwrap();
        if !lib.read_only() {
            lib.rescan().unwrap();
        }
        Env { _d: d, lib, dir }
    }
    fn env() -> Env {
        env_host("pc-a")
    }

    fn meta() -> ScrapedMeta {
        ScrapedMeta {
            site: "otomi".into(),
            url: "https://site.test/g".into(),
            title: "Test Game".into(),
            developer: Some("Dev".into()),
            version: Some("v1.5".into()),
            description: Some("Beschrijving".into()),
            tags: vec!["a".into(), "b".into(), "A".into()],
            engine: None,
            cover: Some("https://img.test/c.png".into()),
            screenshots: vec![
                "https://img.test/s1.jpg".into(),
                "https://img.test/s2.webp".into(),
            ],
            released: None,
            ..Default::default()
        }
    }

    fn fake() -> Fake {
        Fake::with(&[
            ("https://img.test/c.png", png(), "image/png"),
            ("https://img.test/s1.jpg", jpg(), "image/jpeg"),
            ("https://img.test/s2.webp", webp(), "image/webp"),
        ])
    }

    fn manifest(e: &Env) -> GameManifest {
        manifest::read_manifest(&e.dir).unwrap().unwrap()
    }
    fn media_files(e: &Env) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(e.dir.join(MEDIA_DIR))
            .map(|r| {
                r.map(|x| x.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn applies_text_sources_media_and_status() {
        let e = env();
        let r = apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        assert!(r.cover_saved);
        assert_eq!(r.screenshots_saved, 2);
        assert_eq!(r.fields_set, ["description", "tags", "developer"]);
        let m = manifest(&e);
        assert_eq!(m.description.as_deref(), Some("Beschrijving"));
        assert_eq!(m.developer.as_deref(), Some("Dev"));
        assert_eq!(m.tags, ["a", "b"]);
        assert_eq!(m.sources.len(), 1);
        assert_eq!(m.sources[0].site, "otomi");
        assert!(m.sources[0].fetched_at.is_some());
        assert_eq!(m.latest_version.as_deref(), Some("1.5"));
        assert_eq!(m.meta_status.as_ref().unwrap().state, MetaState::Linked);
        let media = m.media.unwrap();
        let cover = media.cover.unwrap();
        assert!(cover.starts_with("cover-") && cover.ends_with(".png"));
        assert_eq!(media.screenshots.len(), 2);
        assert!(
            media.screenshots[0].starts_with("shot-01-") && media.screenshots[0].ends_with(".jpg")
        );
        assert!(media.screenshots[1].ends_with(".webp"));
        assert_eq!(media_files(&e).len(), 3);
        // JSON names.
        let json = fs::read_to_string(e.dir.join("game.json")).unwrap();
        for k in [
            "\"media\"",
            "\"metaStatus\"",
            "\"checkedAt\"",
            "\"latestVersion\"",
            "\"fetchedAt\"",
        ] {
            assert!(json.contains(k), "{k}");
        }
        assert!(json.contains("\"state\": \"linked\""));
    }

    #[test]
    fn cover_shows_in_games_and_follows_rescan() {
        let mut e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let games = e.lib.games().unwrap();
        let name = manifest(&e).media.unwrap().cover.unwrap();
        let want = e.dir.join(MEDIA_DIR).join(&name);
        assert_eq!(
            games[0].cover.as_deref(),
            Some(want.to_string_lossy().as_ref())
        );
        // Clear the index and rebuild it from game.json.
        e.lib.rescan_with(crate::model::ScanMode::Full).unwrap();
        assert!(e.lib.games().unwrap()[0].cover.is_some());
        // Cover gone from the manifest -> after a rescan also gone from the index.
        edit_manifest_with(&e.dir, |m| m.media = None).unwrap();
        e.lib.rescan_with(crate::model::ScanMode::Full).unwrap();
        assert_eq!(e.lib.games().unwrap()[0].cover, None);
        // A name with a path is never followed.
        edit_manifest_with(&e.dir, |m| {
            m.media = Some(Media {
                cover: Some("..\\..\\x.png".into()),
                screenshots: vec![],
                ..Default::default()
            })
        })
        .unwrap();
        e.lib.rescan_with(crate::model::ScanMode::Full).unwrap();
        assert_eq!(e.lib.games().unwrap()[0].cover, None);
    }

    #[test]
    fn user_edited_fields_are_kept() {
        let e = env();
        edit_manifest_with(&e.dir, |m| {
            m.description = Some("Mijn tekst".into());
            m.tags = vec!["eigen".into()];
            m.user_edited = vec!["description".into(), "tags".into()];
        })
        .unwrap();
        let r = apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        assert_eq!(r.kept_user_edited, ["description", "tags"]);
        assert_eq!(r.fields_set, ["developer"]);
        let m = manifest(&e);
        assert_eq!(m.description.as_deref(), Some("Mijn tekst"));
        assert_eq!(m.tags, ["eigen"]);
        assert_eq!(m.developer.as_deref(), Some("Dev"));
        assert_eq!(m.user_edited, ["description", "tags"]);
    }

    #[test]
    fn empty_site_values_do_not_blank_existing() {
        let e = env();
        edit_manifest_with(&e.dir, |m| {
            m.description = Some("oud".into());
            m.tags = vec!["t".into()];
        })
        .unwrap();
        let mut mt = meta();
        mt.description = None;
        mt.tags.clear();
        mt.developer = Some("  ".into());
        mt.version = Some("Final".into());
        mt.cover = None;
        mt.screenshots.clear();
        let r = apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        assert!(r.fields_set.is_empty());
        let m = manifest(&e);
        assert_eq!(m.description.as_deref(), Some("oud"));
        assert_eq!(m.tags, ["t"]);
        assert_eq!(m.developer, None);
        // An incomparable version ("Final") stays raw; without a difference from the baseline
        // that gives no update label.
        assert_eq!(m.latest_version.as_deref(), Some("Final"));
        assert!(!update_available(&m));
        assert_eq!(m.media, None);
    }

    #[test]
    fn failed_cover_keeps_old_cover_and_still_applies_text() {
        let e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let old = manifest(&e).media.unwrap();
        let mut mt = meta();
        mt.description = Some("Nieuw".into());
        mt.cover = Some("https://img.test/missing.png".into());
        mt.screenshots = vec!["https://img.test/also-missing.png".into()];
        let r = apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        assert!(!r.cover_saved);
        assert_eq!(r.images_failed, 2);
        let m = manifest(&e);
        assert_eq!(m.description.as_deref(), Some("Nieuw"));
        assert_eq!(m.media.as_ref().unwrap(), &old);
        assert_eq!(media_files(&e).len(), 3);
    }

    #[test]
    fn replacing_media_removes_only_own_old_files() {
        let e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let old = manifest(&e).media.unwrap();
        // A foreign file in _media always stays.
        let foreign = e.dir.join(MEDIA_DIR).join("eigen-plaatje.png");
        fs::write(&foreign, b"mijn").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        let f = Fake::with(&[
            ("https://img.test/c.png", jpg(), "image/jpeg"),
            ("https://img.test/s1.jpg", jpg(), "image/jpeg"),
            ("https://img.test/s2.webp", webp(), "image/webp"),
        ]);
        let mt = meta();
        apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        let new = manifest(&e).media.unwrap();
        assert_ne!(new.cover, old.cover);
        assert!(new.cover.as_ref().unwrap().ends_with(".jpg"));
        assert_eq!(new.screenshots.len(), 2);
        let files = media_files(&e);
        assert!(files.contains(&"eigen-plaatje.png".to_string()));
        assert!(files.contains(new.cover.as_ref().unwrap()));
        assert!(!files.contains(old.cover.as_ref().unwrap()));
        for s in &old.screenshots {
            assert!(!files.contains(s));
        }
        assert_eq!(files.len(), 4);
        assert!(foreign.is_file());
    }

    #[test]
    fn host_not_in_allowlist_is_skipped_without_request() {
        let e = env();
        let mut mt = meta();
        mt.cover = Some("https://evil.test/c.png".into());
        mt.screenshots = vec![
            "http://img.test.evil.test/x.png".into(),
            "ftp://img.test/x.png".into(),
            "file:///C:/x.png".into(),
            "https://img.test/s1.jpg".into(),
        ];
        let f = fake();
        let r = apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        assert_eq!(r.images_skipped, 4);
        assert_eq!(r.screenshots_saved, 1);
        assert_eq!(*f.calls.lock().unwrap(), ["https://img.test/s1.jpg"]);
        // The disallowed cover is replaced by a copy of the first screenshot.
        assert_eq!(
            manifest(&e).media.unwrap().cover_url.as_deref(),
            Some("https://img.test/s1.jpg")
        );
    }

    #[test]
    fn magic_byte_and_content_type_mismatch_rejected() {
        let e = env();
        let f = Fake::with(&[
            ("https://img.test/a.png", jpg(), "image/png"),
            (
                "https://img.test/b.png",
                b"<html>nope</html>".to_vec(),
                "image/png",
            ),
            ("https://img.test/c.png", png(), "text/html"),
            ("https://img.test/d.png", png(), "image/png; charset=binary"),
            (
                "https://img.test/e.svg",
                b"<svg/>".to_vec(),
                "image/svg+xml",
            ),
        ]);
        let mut mt = meta();
        mt.cover = Some("https://img.test/a.png".into());
        mt.screenshots = vec![
            "https://img.test/b.png".into(),
            "https://img.test/c.png".into(),
            "https://img.test/e.svg".into(),
            "https://img.test/d.png".into(),
        ];
        let r = apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        assert_eq!(r.images_failed, 4);
        assert_eq!(r.screenshots_saved, 1);
        assert_eq!(media_files(&e).len(), 1);
    }

    #[test]
    fn oversized_image_rejected() {
        let e = env();
        let mut big = png();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        let f = Fake::with(&[("https://img.test/c.png", big, "image/png")]);
        let mut mt = meta();
        mt.screenshots.clear();
        let r = apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        assert!(!r.cover_saved);
        assert_eq!(r.images_failed, 1);
    }

    #[test]
    fn at_most_twelve_screenshots() {
        let e = env();
        let mut items = Vec::new();
        let urls: Vec<String> = (0..20)
            .map(|i| format!("https://img.test/s{i}.png"))
            .collect();
        for u in &urls {
            items.push((u.as_str(), png(), "image/png"));
        }
        let f = Fake::with(&items);
        let mut mt = meta();
        mt.cover = None;
        mt.screenshots = urls.clone();
        let r = apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        assert_eq!(r.screenshots_saved, MAX_SCREENSHOTS);
        assert_eq!(f.calls.lock().unwrap().len(), MAX_SCREENSHOTS);
        // Plus the cover: a copy of the first screenshot.
        assert_eq!(media_files(&e).len(), MAX_SCREENSHOTS + 1);
    }

    #[test]
    fn sources_dedupe_by_site() {
        let e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let mut other = meta();
        other.site = "ryuu".into();
        other.url = "https://ryuu.test/g".into();
        apply(&e.lib, &e.dir, &other, &fake(), HOSTS).unwrap();
        let mut again = meta();
        again.url = "https://site.test/g2".into();
        apply(&e.lib, &e.dir, &again, &fake(), HOSTS).unwrap();
        let m = manifest(&e);
        assert_eq!(m.sources.len(), 2);
        assert_eq!(
            m.sources.iter().find(|s| s.site == "otomi").unwrap().url,
            "https://site.test/g2"
        );
        assert_eq!(
            m.sources.iter().find(|s| s.site == "ryuu").unwrap().url,
            "https://ryuu.test/g"
        );
    }

    #[test]
    fn read_only_library_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("common").join("Test Game");
        fs::create_dir_all(dir.join("1.0")).unwrap();
        fs::write(
            dir.join("game.json"),
            game_json("id-1", "Test Game", "1.0", Engine::Unknown),
        )
        .unwrap();
        fs::create_dir_all(d.path().join(".launcher")).unwrap();
        fs::write(d.path().join(".launcher").join("lock"), "andere-pc").unwrap();
        let lib = Library::open(d.path(), "pc-a").unwrap();
        assert!(lib.read_only());
        let before = fs::read_to_string(dir.join("game.json")).unwrap();
        let f = fake();
        assert_eq!(
            apply(&lib, &dir, &meta(), &f, HOSTS),
            Err(ScrapeError::ReadOnly)
        );
        assert!(f.calls.lock().unwrap().is_empty());
        assert!(!dir.join(MEDIA_DIR).exists());
        assert_eq!(fs::read_to_string(dir.join("game.json")).unwrap(), before);
    }

    #[test]
    fn missing_or_corrupt_manifest_writes_nothing() {
        let e = env();
        let f = fake();
        fs::write(e.dir.join("game.json"), "{kapot").unwrap();
        let r = apply(&e.lib, &e.dir, &meta(), &f, HOSTS);
        assert!(matches!(r, Err(ScrapeError::Library(_))));
        assert_eq!(
            fs::read_to_string(e.dir.join("game.json")).unwrap(),
            "{kapot"
        );
        assert!(!e.dir.join(MEDIA_DIR).exists());
        assert!(f.calls.lock().unwrap().is_empty());
        fs::remove_file(e.dir.join("game.json")).unwrap();
        let r = apply(&e.lib, &e.dir, &meta(), &f, HOSTS);
        assert!(matches!(r, Err(ScrapeError::Library(_))));
        assert!(!e.dir.join("game.json").exists());
        assert!(!e.dir.join(MEDIA_DIR).exists());
    }

    #[test]
    fn manifest_vanishing_after_download_cleans_new_files() {
        let e = env();
        let dl = download_media(&e.dir, &meta(), &fake(), HOSTS);
        assert_eq!(media_files(&e).len(), 3);
        fs::write(e.dir.join("game.json"), "{kapot").unwrap();
        assert!(commit(&e.lib, &e.dir, &meta(), &dl).is_err());
        assert!(media_files(&e).is_empty());
        assert_eq!(
            fs::read_to_string(e.dir.join("game.json")).unwrap(),
            "{kapot"
        );
    }

    #[test]
    fn rejects_dir_outside_common() {
        let e = env();
        let outside = e._d.path().join("elders");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("game.json"), "{}").unwrap();
        for d in [
            outside.clone(),
            e._d.path().join("common"),
            e.dir.join("1.0").join("..").join("..").join(".."),
        ] {
            assert!(
                matches!(
                    apply(&e.lib, &d, &meta(), &fake(), HOSTS),
                    Err(ScrapeError::Library(_))
                ),
                "{}",
                d.display()
            );
        }
        assert_eq!(fs::read_to_string(outside.join("game.json")).unwrap(), "{}");
    }

    #[test]
    fn unknown_manifest_fields_survive() {
        let e = env();
        edit_manifest_with(&e.dir, |m| {
            m.extra.insert("toekomst".into(), serde_json::json!(7));
        })
        .unwrap();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        assert!(
            fs::read_to_string(e.dir.join("game.json"))
                .unwrap()
                .contains("\"toekomst\": 7")
        );
    }

    #[test]
    fn update_available_compares_with_newest_local() {
        let e = env();
        edit_manifest_with(&e.dir, |m| {
            m.versions[0].version = Some("1.2".into());
        })
        .unwrap();
        let mut mt = meta();
        mt.version = Some("1.10".into());
        let r = apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        assert!(r.update_available);
        assert!(update_available(&manifest(&e)));
        mt.version = Some("v1.2".into());
        let r = apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        assert!(!r.update_available);
        mt.version = Some("1.0".into());
        assert!(
            !apply(&e.lib, &e.dir, &mt, &fake(), HOSTS)
                .unwrap()
                .update_available
        );
        // Without a local version never an update.
        edit_manifest_with(&e.dir, |m| m.versions[0].version = None).unwrap();
        mt.version = Some("9.9".into());
        assert!(
            !apply(&e.lib, &e.dir, &mt, &fake(), HOSTS)
                .unwrap()
                .update_available
        );
    }

    #[test]
    fn unchanged_media_urls_are_not_downloaded_again() {
        let e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let m = manifest(&e);
        let prev = m.media.clone().unwrap();
        assert_eq!(prev.cover_url.as_deref(), Some("https://img.test/c.png"));
        assert_eq!(prev.screenshot_urls.len(), 2);
        // Same URLs and files present: no image again.
        let f = fake();
        let dl = download_media_reusing(&e.dir, &meta(), &f, HOSTS, &prev);
        assert!(f.calls.lock().unwrap().is_empty());
        assert_eq!(dl, DownloadedMedia::default());
        commit(&e.lib, &e.dir, &meta(), &dl).unwrap();
        assert_eq!(manifest(&e).media.unwrap(), prev, "manifest ongewijzigd");
        assert_eq!(media_files(&e).len(), 3);
        // Different cover URL: only the cover is fetched again.
        let mut mt = meta();
        mt.cover = Some("https://img.test/c2.png".into());
        let f = Fake::with(&[("https://img.test/c2.png", png(), "image/png")]);
        let dl = download_media_reusing(&e.dir, &mt, &f, HOSTS, &prev);
        assert_eq!(f.calls.lock().unwrap().len(), 1);
        assert!(dl.cover.is_some() && dl.screenshots.is_empty());
        commit(&e.lib, &e.dir, &mt, &dl).unwrap();
        let media = manifest(&e).media.unwrap();
        assert_eq!(media.cover_url.as_deref(), Some("https://img.test/c2.png"));
        assert_eq!(media.screenshots, prev.screenshots);
        assert_eq!(media_files(&e).len(), 3, "oude cover opgeruimd");
        // Missing file: download again anyway.
        fs::remove_file(e.dir.join(MEDIA_DIR).join(&media.screenshots[0])).unwrap();
        let f = fake();
        let dl = download_media_reusing(&e.dir, &mt, &f, HOSTS, &media);
        assert_eq!(dl.screenshots.len(), 2);
    }

    #[test]
    fn missing_or_failed_cover_falls_back_to_first_screenshot() {
        let e = env();
        let first = meta().screenshots[0].clone();
        // No cover from the site: the first screenshot becomes the cover.
        let mut mt = meta();
        mt.cover = None;
        apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        let media = manifest(&e).media.unwrap();
        assert!(media.cover.is_some());
        assert_eq!(media.cover_url.as_deref(), Some(first.as_str()));
        // Refresh again: download nothing again.
        let f = fake();
        let dl = download_media_reusing(&e.dir, &mt, &f, HOSTS, &media);
        assert!(f.calls.lock().unwrap().is_empty());
        assert_eq!(dl, DownloadedMedia::default());
        // Cover from the site failed: the first screenshot then too.
        let e = env();
        let mut mt = meta();
        mt.cover = Some("https://img.test/missing.png".into());
        apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        let media = manifest(&e).media.unwrap();
        assert!(media.cover.is_some());
        assert_eq!(media.cover_url.as_deref(), Some(first.as_str()));
    }

    #[test]
    fn logo_and_hero_are_downloaded_with_their_own_names_and_png_is_kept() {
        let e = env();
        let mut mt = meta();
        mt.site = "sgdb".into();
        mt.cover = None;
        mt.screenshots.clear();
        mt.logo = Some("https://img.test/l.png".into());
        mt.hero = Some("https://img.test/h.jpg".into());
        let f = Fake::with(&[
            ("https://img.test/l.png", png(), "image/png"),
            ("https://img.test/h.jpg", jpg(), "image/jpeg"),
        ]);
        apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        let media = manifest(&e).media.unwrap();
        let (logo, hero) = (media.logo.unwrap(), media.hero.unwrap());
        assert!(
            logo.starts_with("logo-") && logo.ends_with(".png"),
            "{logo}"
        );
        assert!(
            hero.starts_with("hero-") && hero.ends_with(".jpg"),
            "{hero}"
        );
        assert_eq!(media.logo_url.as_deref(), Some("https://img.test/l.png"));
        assert_eq!(media.hero_url.as_deref(), Some("https://img.test/h.jpg"));
        // A logo from a disallowed host is not even requested.
        let e = env();
        mt.logo = Some("https://evil.test/l.png".into());
        mt.hero = None;
        let f = Fake::with(&[("https://evil.test/l.png", png(), "image/png")]);
        apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        assert!(f.calls.lock().unwrap().is_empty());
        assert!(manifest(&e).media.is_none_or(|m| m.logo.is_none()));
    }

    #[test]
    fn text_only_apply_keeps_existing_media() {
        let e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let before = manifest(&e).media.unwrap();
        let dl = DownloadedMedia::default();
        let mut mt = meta();
        mt.description = Some("Nieuw".into());
        commit(&e.lib, &e.dir, &mt, &dl).unwrap();
        let m = manifest(&e);
        assert_eq!(m.media.unwrap(), before);
        assert_eq!(m.description.as_deref(), Some("Nieuw"));
    }

    #[test]
    fn latest_version_follows_preferred_source_with_a_version() {
        let e = env();
        let mut a = meta();
        a.site = "ryuu".into();
        a.version = Some("3.0".into());
        apply(&e.lib, &e.dir, &a, &fake(), HOSTS).unwrap();
        assert_eq!(manifest(&e).latest_version.as_deref(), Some("3.0"));
        let mut b = meta();
        b.site = "otomi".into();
        b.version = Some("2.0".into());
        apply(&e.lib, &e.dir, &b, &fake(), HOSTS).unwrap();
        // otomi comes before ryuu.
        assert_eq!(manifest(&e).latest_version.as_deref(), Some("2.0"));
        // If the preferred site no longer names a version, that of the other source applies.
        b.version = None;
        apply(&e.lib, &e.dir, &b, &fake(), HOSTS).unwrap();
        assert_eq!(manifest(&e).latest_version.as_deref(), Some("3.0"));
        // Without sources no version and thus no update notice.
        edit_manifest_with(&e.dir, |m| {
            m.sources.clear();
            recompute_latest(m);
            m.versions[0].version = Some("1.0".into());
        })
        .unwrap();
        let m = manifest(&e);
        assert_eq!(m.latest_version, None);
        assert!(!update_available(&m));
        let mut m2 = m.clone();
        m2.latest_version = Some("9.0".into());
        assert!(!update_available(&m2), "geen bron: nooit een updatemelding");
    }

    #[test]
    fn stale_part_files_are_removed_by_prepare_but_nothing_else() {
        let e = env();
        let media = e.dir.join(MEDIA_DIR);
        fs::create_dir_all(&media).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(3 * 3600);
        let old_part = media.join(".dl-1-0.part");
        let new_part = media.join(".dl-2-0.part");
        let old_other = media.join("eigen.part");
        let old_png = media.join("cover-1.png");
        let old_tmp = media.join("..dl-1-0.part.tmp.123-abc.tmp");
        let old_foreign_tmp = media.join("vreemd.tmp");
        for p in [
            &old_part,
            &new_part,
            &old_other,
            &old_png,
            &old_tmp,
            &old_foreign_tmp,
        ] {
            fs::write(p, b"x").unwrap();
        }
        for p in [&old_part, &old_other, &old_png, &old_tmp, &old_foreign_tmp] {
            fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        prepare(&e.lib, &e.dir).unwrap();
        assert!(!old_part.exists());
        assert!(!old_tmp.exists(), "oude tmp van write_atomic_bytes");
        assert!(old_foreign_tmp.exists());
        assert!(new_part.exists(), "jonger dan een uur blijft staan");
        assert!(old_other.exists(), "geen eigen naam: blijft staan");
        assert!(old_png.exists());
    }

    #[test]
    fn junction_media_dir_cover_is_not_listed() {
        let mut e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let name = manifest(&e).media.unwrap().cover.unwrap();
        assert!(e.lib.games().unwrap()[0].cover.is_some());
        // `_media` becomes a junction to a folder elsewhere with a file of the same name.
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join(&name), png()).unwrap();
        fs::remove_dir_all(e.dir.join(MEDIA_DIR)).unwrap();
        assert!(junction(&e.dir.join(MEDIA_DIR), outside.path()));
        assert!(e.lib.games().unwrap()[0].cover.is_none());
        // Also after a re-index (the cover is then still in the cache or not).
        e.lib.rescan_with(crate::model::ScanMode::Full).unwrap();
        assert!(e.lib.games().unwrap()[0].cover.is_none());
    }

    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn junction_media_dir_is_refused() {
        let e = env();
        let outside = tempfile::tempdir().unwrap();
        assert!(junction(&e.dir.join(MEDIA_DIR), outside.path()));
        let f = fake();
        assert!(matches!(
            apply(&e.lib, &e.dir, &meta(), &f, HOSTS),
            Err(ScrapeError::Library(_))
        ));
        assert!(f.calls.lock().unwrap().is_empty());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        // Deleting via the junction does not happen either.
        fs::write(outside.path().join("x.png"), b"x").unwrap();
        remove_own_media(&e.dir, &["x.png".to_string()]);
        assert!(outside.path().join("x.png").exists());
    }

    #[test]
    fn junction_game_dir_is_refused() {
        let e = env();
        let outside = tempfile::tempdir().unwrap();
        fs::write(
            outside.path().join("game.json"),
            game_json("id-2", "Elders", "1.0", Engine::Unknown),
        )
        .unwrap();
        let link = e._d.path().join("common").join("Linked");
        assert!(junction(&link, outside.path()));
        let r = apply(&e.lib, &link, &meta(), &fake(), HOSTS);
        assert!(matches!(r, Err(ScrapeError::Library(_))));
        assert!(!outside.path().join(MEDIA_DIR).exists());
        // A junction higher up the path (common itself) too.
        let sub = link.join("sub");
        fs::create_dir_all(&sub).unwrap();
        assert!(apply(&e.lib, &sub, &meta(), &fake(), HOSTS).is_err());
    }

    #[test]
    fn content_type_aliases_accepted_when_magic_matches() {
        let e = env();
        let f = Fake::with(&[
            ("https://img.test/a.jpg", jpg(), "image/jpg"),
            ("https://img.test/b.png", png(), "application/octet-stream"),
            ("https://img.test/c.webp", webp(), "binary/octet-stream"),
            ("https://img.test/d.png", jpg(), "image/png"),
            (
                "https://img.test/e.bin",
                b"zip".to_vec(),
                "application/octet-stream",
            ),
            ("https://img.test/f.png", png(), "image/jpeg"),
        ]);
        let mut mt = meta();
        mt.cover = None;
        mt.screenshots = ["a.jpg", "b.png", "c.webp", "d.png", "e.bin", "f.png"]
            .iter()
            .map(|n| format!("https://img.test/{n}"))
            .collect();
        let r = apply(&e.lib, &e.dir, &mt, &f, HOSTS).unwrap();
        assert_eq!(r.screenshots_saved, 3);
        assert_eq!(r.images_failed, 3);
    }

    #[test]
    fn write_new_file_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let a = write_new_file(d.path(), "cover", "png", b"een").unwrap();
        let b = write_new_file(d.path(), "cover", "png", b"twee").unwrap();
        assert_ne!(a, b);
        assert_eq!(fs::read(d.path().join(&a)).unwrap(), b"een");
        assert_eq!(fs::read(d.path().join(&b)).unwrap(), b"twee");
        // All temporary files have been cleaned up.
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 2);
    }

    #[test]
    fn smaller_screenshot_set_keeps_old_and_deletes_fresh() {
        let e = env();
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        let old = manifest(&e).media.unwrap();
        assert_eq!(old.screenshots.len(), 2);
        std::thread::sleep(std::time::Duration::from_millis(3));
        let mut mt = meta();
        mt.screenshots = vec!["https://img.test/s1.jpg".into()];
        let r = apply(&e.lib, &e.dir, &mt, &fake(), HOSTS).unwrap();
        assert_eq!(r.screenshots_saved, 0);
        let m = manifest(&e).media.unwrap();
        assert_eq!(m.screenshots, old.screenshots);
        // cover (replaced) + 2 old screenshots, no fresh screenshot left.
        assert_eq!(media_files(&e).len(), 3);
        // Equal or larger does replace.
        std::thread::sleep(std::time::Duration::from_millis(3));
        apply(&e.lib, &e.dir, &meta(), &fake(), HOSTS).unwrap();
        assert_ne!(manifest(&e).media.unwrap().screenshots, old.screenshots);
        assert_eq!(media_files(&e).len(), 3);
    }

    #[test]
    fn media_dir_never_recreates_a_missing_game_folder() {
        let d = tempfile::tempdir().unwrap();
        let game = d.path().join("common").join("Gone");
        let media = game.join(MEDIA_DIR);
        // Game folder missing (renamed): no ghost folder.
        assert!(ensure_media_dir(&game, &media).is_err());
        assert!(!game.exists());
        fs::create_dir_all(&game).unwrap();
        ensure_media_dir(&game, &media).unwrap();
        assert!(media.is_dir());
        ensure_media_dir(&game, &media).unwrap();
    }

    #[test]
    fn plain_media_name_rules() {
        for ok in ["cover-1.png", "shot-01-5.jpg", "a b.png", "CONSOLE.png"] {
            assert!(plain_media_name(ok), "{ok}");
        }
        for bad in [
            "", ".", "..", "a.", "a ", "a/b", "a\\b", "c:x", "CON", "con.png", "NUL.txt",
            "Aux.x.y", "COM1", "lpt9.png", "PRN.",
        ] {
            assert!(!plain_media_name(bad), "{bad}");
        }
        assert!(plain_media_name("COM0.png"));
    }

    #[test]
    fn parse_latest_version_cases() {
        for (i, o) in [
            ("v0.5.1", Some("0.5.1")),
            (" 1.0 ", Some("1.0")),
            ("V 2.1b", Some("2.1b")),
            ("Final", None),
            ("Ch. 3", None),
            ("", None),
            ("1.0 [Public]", None),
        ] {
            assert_eq!(parse_latest_version(i).as_deref(), o, "{i}");
        }
    }

    #[test]
    fn sniff_kinds() {
        assert_eq!(sniff(&png()).unwrap().0, "png");
        assert_eq!(sniff(&jpg()).unwrap().0, "jpg");
        assert_eq!(sniff(&webp()).unwrap().0, "webp");
        assert_eq!(sniff(b"GIF89a....").unwrap().0, "gif");
        assert!(sniff(b"RIFF\0\0\0\0WAVE").is_none());
        // AVIF: major brand avif/avis, or avif as compatible brand.
        let ftyp = |major: &[u8; 4], compat: &[&[u8; 4]]| {
            let mut v = vec![0, 0, 0, (16 + 4 * compat.len()) as u8];
            v.extend_from_slice(b"ftyp");
            v.extend_from_slice(major);
            v.extend_from_slice(&[0, 0, 0, 0]);
            for c in compat {
                v.extend_from_slice(*c);
            }
            v.extend_from_slice(b"meta....");
            v
        };
        assert_eq!(
            sniff(&ftyp(b"avif", &[b"mif1"])).unwrap(),
            ("avif", "image/avif")
        );
        assert_eq!(sniff(&ftyp(b"avis", &[])).unwrap().0, "avif");
        assert_eq!(
            sniff(&ftyp(b"mif1", &[b"miaf", b"avif"])).unwrap().0,
            "avif"
        );
        assert!(sniff(&ftyp(b"mp42", &[b"isom"])).is_none());
        assert!(sniff(&ftyp(b"heic", &[b"mif1"])).is_none());
        assert!(sniff(b"\0\0\0\x10ftyp").is_none());
        assert!(content_type_ok("image/avif", "image/avif"));
        assert!(sniff(b"").is_none());
    }
}
