//! Metadata worker: queue of games, searching the sites, linking and applying.
//!
//! Rules:
//! - The library lock (`AppState::library`) is never held during network traffic:
//!   first read the local data under the lock, then release it, then fetch/download, and only
//!   afterwards lock briefly again for `commit` or a manifest change.
//! - `MetaState::edit` serializes all `game.json` changes by the scrapers (from `prepare`
//!   through `commit`, and `set/reset/unlink`). Order: `edit` -> `library`. It is not the
//!   library lock, because downloading happens inside it.
//! - Link automatically only on `Sure`; otherwise `NeedsChoice` with candidates in
//!   `.launcher\cache\scrape\candidates\<gamefolder>.json` (candidate data only, never raw HTML).
//! - An error on one site does not stop the other sites.

use super::apply::{self, ApplyReport};
use super::f95::F95;
use super::fetch::MAX_PAGE_BYTES;
use super::matching::{self, Confidence, Local};
use super::merge;
use super::normalize::code_in;
use super::util::{lib_err, now};
use super::webview_fetch::F95Router;
use super::{
    Candidate, Fetcher, HttpFetcher, MetaSource, Role, ScrapeError, Source, open_sources, registry,
    registry_all,
};
use crate::commands::{AppState, lock, missing_library_error, open_error_of};
use crate::fsops::write_atomic;
use crate::i18n::tr;
use crate::library::{
    Library, edit_manifest_with, newest_folder, plain_media_name, update_available,
};
use crate::manifest::{self, MetaState as State, MetaStatus, SourceLink};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

pub const MAX_STORED_CANDIDATES: usize = 8;
pub const MAX_SEARCH_RESULTS: usize = 30;
pub const READ_ONLY_CODE: &str = "[READ_ONLY]";
pub const BLOCKED_CODE: &str = "[BLOCKED]";
pub const LOGIN_REQUIRED_CODE: &str = "[LOGIN_REQUIRED]";
pub const F95_DISABLED_CODE: &str = "[F95_DISABLED]";
pub const URL_UNKNOWN_CODE: &str = "[META_URL_UNKNOWN]";
const F95_ID: &str = "f95";
pub const FIELDS: [&str; 3] = ["description", "tags", "developer"];

/// A candidate with score and certainty (`sure` / `likely` / `unlikely`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedCandidate {
    pub candidate: Candidate,
    pub score: u32,
    pub confidence: String,
}

fn conf_name(c: Confidence) -> &'static str {
    match c {
        Confidence::Sure => "sure",
        Confidence::Likely => "likely",
        Confidence::Unlikely => "unlikely",
    }
}

/// What the worker reports to the outside.
pub trait MetaUi: Send + Sync {
    fn changed(&self, game_id: i64);
    fn progress(&self, done: usize, total: usize);
}

/// Kind of job in the metadata queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobKind {
    /// Full processing: refresh or search, plus the F95 side search.
    #[default]
    Full,
    /// Only the F95 side search (after logging in to F95Zone), calm and pausable.
    F95Only,
    /// Only the supplementary and image sources (for a game that already has a primary source).
    Enrich,
}

#[derive(Default)]
struct MetaQueue {
    /// (library root, game id, kind): a job belongs to the library it was scheduled in.
    jobs: VecDeque<(PathBuf, i64, JobKind)>,
    done: usize,
    total: usize,
    /// The user paused the queue: the worker picks nothing up.
    paused: bool,
}

/// State of the queue for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStatus {
    pub queued: usize,
    pub done: usize,
    pub total: usize,
    pub paused: bool,
    /// Sources that turned out to be blocked during this session and are therefore skipped
    /// (currently only "fanza"); the UI reports this once, the Test button gives the explanation.
    pub blocked_sources: &'static [&'static str],
}

/// The blocked, skipped sources (see QueueStatus).
pub fn blocked_sources() -> &'static [&'static str] {
    if super::fanza::is_blocked() {
        &["fanza"]
    } else {
        &[]
    }
}

/// `<library>\.launcher\cache\scrape\queue.json`: the queue survives a restart.
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct QueueFile {
    /// Game folders still to do.
    jobs: Vec<String>,
    /// Of those, only the F95 side search.
    f95_only: Vec<String>,
    /// Of those, only the supplementary sources.
    enrich_only: Vec<String>,
    done: usize,
    total: usize,
    paused: bool,
}

/// State of the metadata worker (part of `AppState`).
pub struct MetaWork {
    queue: Mutex<MetaQueue>,
    wake: (Mutex<bool>, Condvar),
    fetcher: Mutex<Option<(PathBuf, Arc<dyn Fetcher>)>>,
    /// The F95 fetcher (hidden WebView2 window); `None` until the app has started.
    f95: Arc<Mutex<Option<Arc<dyn Fetcher>>>>,
    /// Serializes `game.json` changes by the scrapers (see module doc).
    pub edit: Mutex<()>,
    /// Game the worker is processing now.
    running: Mutex<Option<i64>>,
    /// Games the user had refreshed themselves: they skip the page cache.
    fresh: Mutex<HashSet<i64>>,
    /// The library whose queue file has already been read.
    loaded: Mutex<Option<PathBuf>>,
    /// `queue.json` existed but was unreadable: the file stays and is only
    /// overwritten on a real change of the queue (not on an empty sync).
    queue_unreadable: AtomicBool,
}

impl Default for MetaWork {
    fn default() -> Self {
        MetaWork {
            loaded: Mutex::new(None),
            queue_unreadable: AtomicBool::new(false),
            running: Mutex::new(None),
            fresh: Mutex::new(HashSet::new()),
            queue: Mutex::new(MetaQueue::default()),
            wake: (Mutex::new(false), Condvar::new()),
            fetcher: Mutex::new(None),
            f95: Arc::new(Mutex::new(None)),
            edit: Mutex::new(()),
        }
    }
}

fn relock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl MetaWork {
    /// Puts games in the queue (no duplicates); returns the number of new ones and wakes the worker.
    pub fn enqueue(&self, root: &Path, ids: &[i64]) -> usize {
        self.enqueue_kind(root, ids, JobKind::Full)
    }

    /// Like `enqueue`, with an explicit kind. An `F95Only` job for a game that is already in the
    /// queue (whatever kind) does nothing; a `Full` job for a game with an
    /// `F95Only` job turns that into a full job (without counting as new).
    pub fn enqueue_kind(&self, root: &Path, ids: &[i64], kind: JobKind) -> usize {
        let mut n = 0;
        {
            let mut q = relock(&self.queue);
            // Jobs of another library (after switching library) lapse.
            let before = q.jobs.len();
            q.jobs.retain(|(r, _, _)| r == root);
            let dropped = before - q.jobs.len();
            q.total = q.total.saturating_sub(dropped);
            for id in ids {
                if let Some(job) = q.jobs.iter_mut().find(|(r, j, _)| r == root && j == id) {
                    // Full beats everything; supplement beats F95-only and also becomes full
                    // (the F95 search then belongs to it too).
                    job.2 = match (job.2, kind) {
                        (old, JobKind::F95Only) => old,
                        (JobKind::Full, _) => JobKind::Full,
                        (_, JobKind::Full) => JobKind::Full,
                        (JobKind::F95Only, JobKind::Enrich) => JobKind::Full,
                        (old, JobKind::Enrich) => old,
                    };
                } else {
                    q.jobs.push_back((root.to_path_buf(), *id, kind));
                    q.total += 1;
                    n += 1;
                }
            }
        }
        if n > 0 {
            self.wake();
        }
        n
    }

    /// Like `enqueue`, for an explicit refresh by the user: pages are fetched fresh
    /// instead of from the cache.
    pub fn enqueue_fresh(&self, root: &Path, id: i64) -> usize {
        relock(&self.fresh).insert(id);
        self.enqueue(root, &[id])
    }

    fn take_fresh(&self, id: i64) -> bool {
        relock(&self.fresh).remove(&id)
    }

    /// Game ids in the queue, in order.
    pub fn queued(&self) -> Vec<i64> {
        relock(&self.queue)
            .jobs
            .iter()
            .map(|(_, id, _)| *id)
            .collect()
    }

    /// Removes a game from the queue (e.g. after "Clear metadata").
    pub fn remove(&self, id: i64) {
        let mut q = relock(&self.queue);
        let before = q.jobs.len();
        q.jobs.retain(|(_, j, _)| *j != id);
        let dropped = before - q.jobs.len();
        q.total = q.total.saturating_sub(dropped);
        drop(q);
        relock(&self.fresh).remove(&id);
    }

    pub fn is_queued(&self, id: i64) -> bool {
        relock(&self.queue).jobs.iter().any(|(_, j, _)| *j == id)
    }

    /// Empties the queue and the counters (library switched).
    pub fn clear(&self) {
        *relock(&self.queue) = MetaQueue::default();
        relock(&self.fresh).clear();
        *relock(&self.loaded) = None;
        self.queue_unreadable.store(false, Ordering::SeqCst);
    }

    pub fn is_running(&self, id: i64) -> bool {
        *relock(&self.running) == Some(id)
    }

    pub fn wake(&self) {
        let (flag, cv) = &self.wake;
        *relock(flag) = true;
        cv.notify_all();
    }

    pub fn wait_wake(&self, timeout: Duration) -> bool {
        let (flag, cv) = &self.wake;
        let guard = relock(flag);
        let (mut guard, _) = cv
            .wait_timeout_while(guard, timeout, |w| !*w)
            .unwrap_or_else(|p| p.into_inner());
        std::mem::replace(&mut *guard, false)
    }

    fn take(&self) -> Option<(PathBuf, i64, JobKind)> {
        let mut q = relock(&self.queue);
        if q.paused {
            return None;
        }
        q.jobs.pop_front()
    }

    /// Pauses or resumes the queue (a running game is still finished).
    pub fn set_paused(&self, paused: bool) {
        relock(&self.queue).paused = paused;
        if !paused {
            self.wake();
        }
    }

    pub fn queue_status(&self) -> QueueStatus {
        let q = relock(&self.queue);
        QueueStatus {
            queued: q.jobs.len(),
            done: q.done,
            total: q.total.max(q.done),
            paused: q.paused,
            blocked_sources: blocked_sources(),
        }
    }

    /// Restores jobs from the queue file (without duplicates) and takes over the counters.
    fn restore(&self, root: &Path, jobs: Vec<(i64, JobKind)>, dropped: bool, file: &QueueFile) {
        let mut q = relock(&self.queue);
        q.jobs.retain(|(r, _, _)| r == root);
        let was_empty = q.jobs.is_empty();
        for (id, kind) in jobs {
            if !q.jobs.iter().any(|(r, j, _)| r == root && *j == id) {
                q.jobs.push_back((root.to_path_buf(), id, kind));
            }
        }
        if was_empty {
            q.done = file.done;
        }
        q.paused |= file.paused;
        let remaining = q.done + q.jobs.len();
        q.total = if dropped {
            remaining
        } else {
            q.total.max(file.total).max(remaining)
        };
    }

    /// Counts a finished job; returns `(done, total)` and resets the counters when the queue is empty.
    fn finish_one(&self) -> (usize, usize) {
        let mut q = relock(&self.queue);
        q.done += 1;
        let out = (q.done, q.total.max(q.done));
        if q.jobs.is_empty() {
            q.done = 0;
            q.total = 0;
        }
        out
    }

    /// Registers the F95 fetcher (pages of f95zone.to always go through it, never through the
    /// HTTP cache).
    pub fn set_f95_fetcher(&self, f: Arc<dyn Fetcher>) {
        *relock(&self.f95) = Some(f);
    }

    pub fn f95_fetcher(&self) -> Option<Arc<dyn Fetcher>> {
        relock(&self.f95).clone()
    }

    /// The shared fetcher instance for this library: an `HttpFetcher` (the limiter applies
    /// per instance) with F95Zone pages routed around it to the F95 fetcher.
    pub fn fetcher_for(&self, root: &Path) -> Result<Arc<dyn Fetcher>, ScrapeError> {
        let mut slot = relock(&self.fetcher);
        if let Some((r, f)) = slot.as_ref()
            && r == root
        {
            return Ok(f.clone());
        }
        // Once per library per session: clean up own outdated cache files.
        super::fetch::prune_cache(&cache_dir(root), super::fetch::CACHE_PRUNE_SECS);
        let http: Arc<dyn Fetcher> = Arc::new(HttpFetcher::new(Some(cache_dir(root)))?);
        let f: Arc<dyn Fetcher> = Arc::new(F95Router::new(http, self.f95.clone()));
        *slot = Some((root.to_path_buf(), f.clone()));
        Ok(f)
    }

    /// Replaces the fetcher for `root` (tests).
    pub fn set_fetcher(&self, root: &Path, f: Arc<dyn Fetcher>) {
        *relock(&self.fetcher) = Some((root.to_path_buf(), f));
    }
}

pub fn cache_dir(root: &Path) -> PathBuf {
    root.join(".launcher").join("cache").join("scrape")
}

fn queue_path(root: &Path) -> PathBuf {
    cache_dir(root).join("queue.json")
}

/// Root of the opened library and whether it is writable.
fn open_root(state: &AppState) -> Option<(PathBuf, bool)> {
    let g = lock(state).ok()?;
    g.as_ref().map(|l| (l.root().to_path_buf(), l.read_only()))
}

/// Reads the queue file of the opened library, once per library per session, and
/// restores the jobs (without duplicates). Games that no longer exist are dropped.
pub fn ensure_queue_loaded(state: &AppState) {
    let Some((root, _)) = open_root(state) else {
        return;
    };
    // Loading and restoring happen under one lock, so that a concurrent `sync_queue` never writes a
    // still-empty queue over the file. `loaded` is only set after restoring.
    let mut loaded = relock(&state.meta.loaded);
    if loaded.as_deref() == Some(root.as_path()) {
        return;
    }
    let text = match std::fs::read_to_string(queue_path(&root)) {
        Ok(t) => t,
        // No (readable) file: nothing to restore.
        Err(_) => {
            *loaded = Some(root);
            return;
        }
    };
    let Ok(file) = serde_json::from_str::<QueueFile>(&text) else {
        // Damaged file: start empty in memory, leave the file alone and only
        // overwrite it when the queue really changes.
        eprintln!("metadata: queue.json is onleesbaar; bestand blijft staan");
        state.meta.queue_unreadable.store(true, Ordering::SeqCst);
        *loaded = Some(root);
        return;
    };
    let mut jobs: Vec<(i64, JobKind)> = Vec::new();
    let mut dropped = false;
    let resolved = with_library(state, |lib| {
        for folder in &file.jobs {
            let id = plain_media_name(folder)
                .then(|| lib.game_id_by_folder(folder).ok().flatten())
                .flatten();
            match id {
                Some(id) => {
                    let kind = if file.f95_only.contains(folder) {
                        JobKind::F95Only
                    } else if file.enrich_only.contains(folder) {
                        JobKind::Enrich
                    } else {
                        JobKind::Full
                    };
                    jobs.push((id, kind));
                }
                None => dropped = true,
            }
        }
        Ok(())
    });
    if resolved.is_ok() {
        state.meta.restore(&root, jobs, dropped, &file);
        *loaded = Some(root);
    }
}

/// Writes the queue to `queue.json` (never for a read-only library). Call this
/// after every change of the queue, outside the `edit` and library locks.
pub fn sync_queue(state: &AppState) {
    ensure_queue_loaded(state);
    let Ok(guard) = lock(state) else { return };
    let Some(lib) = guard.as_ref() else { return };
    if lib.read_only() {
        return;
    }
    let root = lib.root().to_path_buf();
    let (jobs, status) = {
        let q = relock(&state.meta.queue);
        let jobs: Vec<(i64, JobKind)> = q
            .jobs
            .iter()
            .filter(|(r, _, _)| *r == root)
            .map(|(_, id, k)| (*id, *k))
            .collect();
        (
            jobs,
            QueueStatus {
                queued: q.jobs.len(),
                done: q.done,
                total: q.total.max(q.done),
                paused: q.paused,
                blocked_sources: blocked_sources(),
            },
        )
    };
    let path = queue_path(&root);
    if jobs.is_empty() && !status.paused && !path.exists() {
        return;
    }
    // Unreadable file: only overwrite on a real change.
    if jobs.is_empty() && !status.paused && state.meta.queue_unreadable.load(Ordering::SeqCst) {
        return;
    }
    state.meta.queue_unreadable.store(false, Ordering::SeqCst);
    let mut file = QueueFile {
        done: status.done,
        total: status.total,
        paused: status.paused,
        ..QueueFile::default()
    };
    for (id, kind) in jobs {
        let Ok(Some(dir)) = lib.game_dir(id) else {
            continue;
        };
        let Some(folder) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        match kind {
            JobKind::F95Only => file.f95_only.push(folder.clone()),
            JobKind::Enrich => file.enrich_only.push(folder.clone()),
            JobKind::Full => {}
        }
        file.jobs.push(folder);
    }
    let Ok(json) = serde_json::to_string_pretty(&file) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = write_atomic(&path, &json);
}

/// The variant label of the F95 candidates file next to the regular candidates.
pub(super) const F95_VARIANT: &str = "f95";

/// `<gamefolder>.json`, or with `variant` `<gamefolder>.<variant>.json` (e.g. `.f95.json`: the F95 candidates
/// of a game that already has another primary source).
pub(super) fn candidates_path(root: &Path, folder: &str, variant: Option<&str>) -> Option<PathBuf> {
    plain_media_name(folder).then(|| {
        let name = match variant {
            Some(v) => format!("{folder}.{v}.json"),
            None => format!("{folder}.json"),
        };
        cache_dir(root).join("candidates").join(name)
    })
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidatesFile {
    checked_at: i64,
    candidates: Vec<RankedCandidate>,
}

/// Error message with `[CODE]` prefix for errors the UI handles separately.
pub fn code_msg(e: &ScrapeError) -> String {
    match e {
        ScrapeError::ReadOnly => format!("{READ_ONLY_CODE} {e}"),
        ScrapeError::Blocked => format!("{BLOCKED_CODE} {e}"),
        ScrapeError::LoginRequired => format!("{LOGIN_REQUIRED_CODE} {e}"),
        _ => e.to_string(),
    }
}

fn with_library<T>(
    state: &AppState,
    f: impl FnOnce(&Library) -> Result<T, ScrapeError>,
) -> Result<T, ScrapeError> {
    let guard = lock(state).map_err(ScrapeError::Library)?;
    match guard.as_ref() {
        Some(l) => f(l),
        None => Err(ScrapeError::Library(missing_library_error(
            open_error_of(state).as_deref(),
        ))),
    }
}

/// All sources, including F95Zone (needed to refresh an existing link and to recognize links and
/// image hosts).
pub fn all_sources() -> Vec<Box<dyn Source>> {
    let mut v = open_sources();
    v.insert(0, Box::new(F95));
    v
}

/// The sources that are searched: F95Zone only if the user has enabled it
/// (`f95Enabled`, after a successful login).
pub fn f95_enabled(state: &AppState) -> bool {
    crate::settings::load(&state.settings_dir).f95_enabled
}

pub fn search_sources(state: &AppState) -> Vec<Box<dyn Source>> {
    // F95Zone follows `f95Enabled`, the other sites the `sources` setting.
    let settings = crate::settings::load(&state.settings_dir);
    all_sources()
        .into_iter()
        .filter(|s| settings.source_enabled(s.id()))
        .collect()
}

/// Preference order (low = better): f95 > kimochi > otomi > ryuu, then the supplementary sources
/// dlsite > vndb > egs > fanza > bangumi. Applies to who becomes primary source with multiple certain
/// hits and to which `latestVersion` counts.
pub fn preference(site: &str) -> usize {
    match site {
        "f95" => 0,
        "kimochi" => 1,
        "otomi" => 2,
        "ryuu" => 3,
        "dlsite" => 4,
        "vndb" => 5,
        "egs" => 6,
        "fanza" => 7,
        "bangumi" => 8,
        _ => 9,
    }
}

fn source_by_id<'a>(sources: &'a [Box<dyn Source>], id: &str) -> Option<&'a dyn Source> {
    sources.iter().map(|s| s.as_ref()).find(|s| s.id() == id)
}

/// Local data of a game, read under the lock.
struct LocalInfo {
    dir: PathBuf,
    folder: String,
    root: PathBuf,
    title: String,
    version: Option<String>,
    developer: Option<String>,
    rj_code: Option<String>,
    linked: Vec<SourceLink>,
    /// The user removed the link themselves or cleared the metadata.
    unlinked: bool,
    /// The user unlinked F95 themselves (while other sources remained).
    f95_unlinked: bool,
    /// Sites unlinked by the user (they do not come back on their own).
    unlinked_sites: Vec<String>,
    /// External ids of the game (`rj`, `vndb`, ...), for direct fetching.
    external_ids: BTreeMap<String, String>,
    /// The status is now `error`.
    status_is_error: bool,
}

impl LocalInfo {
    fn local(&self) -> Local<'_> {
        Local {
            title: &self.title,
            version: self.version.as_deref(),
            developer: self.developer.as_deref(),
            rj_code: self.rj_code.as_deref(),
        }
    }
}

fn game_not_found() -> ScrapeError {
    ScrapeError::Library(tr("scrape.game_not_found", &[]))
}

/// Checks (writable, game folder, manifest) and reads the local data.
fn read_local(state: &AppState, game_id: i64) -> Result<LocalInfo, ScrapeError> {
    // As long as the organizer (rename, merge, repair) is working, the scraper does not touch the
    // game folders: a renamed folder would otherwise come back as a ghost folder.
    if state.organizer_busy.load(Ordering::SeqCst) {
        return Err(ScrapeError::Library(tr("org.busy", &[])));
    }
    with_library(state, |lib| {
        let dir = lib
            .game_dir(game_id)
            .map_err(lib_err)?
            .ok_or_else(game_not_found)?;
        apply::prepare(lib, &dir)?;
        let m = manifest::read_manifest(&dir)
            .map_err(lib_err)?
            .ok_or_else(game_not_found)?;
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // After renaming the folder the RJ code is still in `externalIds.rj`.
        let rj_code = code_in(&m.title)
            .or_else(|| code_in(&folder))
            .or_else(|| m.external_ids.get("rj").and_then(|c| code_in(c)));
        Ok(LocalInfo {
            version: newest_folder(&m).and_then(|v| v.version.clone()),
            developer: m.developer.clone(),
            title: m.title,
            unlinked: m.meta_status.as_ref().is_some_and(|s| s.unlinked),
            status_is_error: m
                .meta_status
                .as_ref()
                .is_some_and(|s| s.state == State::Error),
            f95_unlinked: m
                .meta_status
                .as_ref()
                .is_some_and(|s| s.unlinked_sites.iter().any(|x| x == F95_ID)),
            unlinked_sites: m
                .meta_status
                .as_ref()
                .map(|s| s.unlinked_sites.clone())
                .unwrap_or_default(),
            external_ids: m.external_ids.clone(),
            linked: m.sources,
            rj_code,
            folder,
            root: lib.root().to_path_buf(),
            dir,
        })
    })
}

/// Searches all sources. Returns the candidates and the errors per site. A site for which no
/// search succeeded counts as an error; the other sites continue. Stops early per site
/// as soon as a search yields a `Sure` (saves requests of 3 s each).
pub(super) fn gather(
    local: &Local,
    queries: &[String],
    fetcher: &dyn Fetcher,
    sources: &[Box<dyn Source>],
    early_stop: bool,
) -> (Vec<Candidate>, Vec<(String, ScrapeError)>) {
    let mut all: Vec<Candidate> = Vec::new();
    let mut errors = Vec::new();
    for src in sources {
        let mut site_cands: Vec<Candidate> = Vec::new();
        let mut ok = false;
        let mut last_err = None;
        for q in queries {
            match fetcher.get_text_with_url(&src.search_url(q), MAX_PAGE_BYTES) {
                Ok((html, url)) => {
                    ok = true;
                    for c in src.parse_search(&html, &url) {
                        if !site_cands.iter().any(|x| x.url == c.url) {
                            site_cands.push(c);
                        }
                    }
                }
                Err(ScrapeError::NotFound) => ok = true,
                Err(e @ (ScrapeError::Blocked | ScrapeError::LoginRequired)) => {
                    last_err = Some(e);
                    break;
                }
                Err(e) => {
                    // Timeout or network error: the other searches of this site would sit out
                    // the same thing; so go straight on to the next site.
                    last_err = Some(e);
                    break;
                }
            }
            if early_stop
                && matching::rank(local, site_cands.clone())
                    .iter()
                    .any(|r| r.2 == Confidence::Sure)
            {
                break;
            }
        }
        if !ok {
            errors.push((
                src.id().to_string(),
                last_err.unwrap_or(ScrapeError::NotFound),
            ));
        }
        all.extend(site_cands);
    }
    (all, errors)
}

fn ranked(local: &Local, cands: Vec<Candidate>) -> Vec<RankedCandidate> {
    matching::rank(local, cands)
        .into_iter()
        .map(|(candidate, score, c)| RankedCandidate {
            candidate,
            score,
            confidence: conf_name(c).to_string(),
        })
        .collect()
}

/// F95 without login is not an error: that source is silently skipped (phase 6).
fn is_silent_error(site: &str, e: &ScrapeError) -> bool {
    site == F95_ID && *e == ScrapeError::LoginRequired
}

/// Search terms for a game: the RJ code (from title, folder or id) first, then the title variants.
fn queries_for_info(info: &LocalInfo) -> Vec<String> {
    let code = info
        .rj_code
        .clone()
        .or_else(|| info.external_ids.get("rj").and_then(|c| code_in(c)));
    let q = matching::queries_with_code(&info.title, code.as_deref());
    if q.is_empty() {
        vec![info.title.trim().to_string()]
    } else {
        q
    }
}

pub(super) fn queries_for(title: &str) -> Vec<String> {
    let q = matching::queries(title);
    if q.is_empty() {
        vec![title.trim().to_string()]
    } else {
        q
    }
}

/// Fetches the page, reads it and applies it to the game. Page and images come in without
/// any lock (new unique file names); only `prepare` + `commit` are under the
/// `edit` lock, so that a manual edit never waits for a download. The final
/// URL after redirects must still belong to the source itself.
#[derive(Clone, Copy)]
struct PageOpts<'a> {
    /// Skip the page cache (explicit refresh by the user).
    fresh: bool,
    /// Use cover and screenshots of this site; otherwise text only.
    media: bool,
    /// Link automatically: the fetched title must fit the local game. `None` for
    /// manual linking and when refreshing an existing link (the user links
    /// by hand precisely when titles differ).
    guard: Option<&'a Local<'a>>,
    /// Automatic path (worker): do not record if the user unlinked or cleared in the meantime.
    auto: bool,
}

/// Does the fetched page fit the local game? At least `Likely` after rescoring.
fn page_matches(local: &Local, meta: &super::ScrapedMeta) -> bool {
    let c = Candidate {
        site: meta.site.clone(),
        title: meta.title.clone(),
        url: meta.url.clone(),
        thumb: None,
        developer: meta.developer.clone(),
        version: meta.version.clone(),
        rj_code: code_in(&meta.title),
        raw_title: Some(meta.title.clone()),
    };
    matching::score(local, &c).1 != Confidence::Unlikely
}

fn apply_page(
    state: &AppState,
    fetcher: &dyn Fetcher,
    src: &dyn Source,
    url: &str,
    dir: &Path,
    opts: PageOpts,
) -> Result<ApplyReport, ScrapeError> {
    let (html, final_url) = if opts.fresh {
        fetcher.get_text_fresh(url, MAX_PAGE_BYTES)?
    } else {
        fetcher.get_text_with_url(url, MAX_PAGE_BYTES)?
    };
    if !src.owns_url(&final_url) {
        return Err(ScrapeError::Network(tr("scrape.redirect_foreign", &[])));
    }
    let meta = src.parse_page(&html, &final_url)?;
    if let Some(local) = opts.guard
        && !page_matches(local, &meta)
    {
        return Err(ScrapeError::Mismatch);
    }
    with_library(state, |l| apply::prepare(l, dir))?;
    // Without media (other than the preferred site) text only; otherwise we reuse a cover or
    // screenshot set that is already in with the same source URLs.
    let prev = manifest::read_manifest(dir)
        .ok()
        .flatten()
        .and_then(|m| m.media)
        .unwrap_or_default();
    let dl = if opts.media {
        apply::download_media_reusing(dir, &meta, fetcher, src.image_hosts(), &prev)
    } else {
        apply::DownloadedMedia::default()
    };
    let _edit = relock(&state.meta.edit);
    if opts.auto {
        let unlinked = manifest::read_manifest(dir)
            .ok()
            .flatten()
            .is_some_and(|m| m.meta_status.is_some_and(|s| s.unlinked));
        if unlinked {
            let fresh: Vec<String> = dl.cover.iter().chain(&dl.screenshots).cloned().collect();
            apply::remove_own_media(dir, &fresh);
            return Err(ScrapeError::Library(tr("scrape.unlinked", &[])));
        }
    }
    with_library(state, |l| apply::commit(l, dir, &meta, &dl))
}

/// `unlinked` keeps the marker that the user removed the link themselves.
fn set_status(
    state: &AppState,
    dir: &Path,
    new: State,
    message: Option<String>,
    unlinked: bool,
) -> Result<(), ScrapeError> {
    let _edit = relock(&state.meta.edit);
    with_library(state, |l| apply::prepare(l, dir))?;
    let at = now();
    edit_manifest_with(dir, |m| {
        let (unlinked_sites, enrich_message) = m
            .meta_status
            .take()
            .map(|s| (s.unlinked_sites, s.enrich_message))
            .unwrap_or_default();
        m.meta_status = Some(MetaStatus {
            state: new,
            checked_at: at,
            message,
            unlinked,
            unlinked_sites,
            enrich_message,
        });
    })
    .map_err(lib_err)
}

fn write_candidates(info: &LocalInfo, cands: &[RankedCandidate], variant: Option<&str>) {
    let Some(path) = candidates_path(&info.root, &info.folder, variant) else {
        return;
    };
    let file = CandidatesFile {
        checked_at: now(),
        candidates: cands.to_vec(),
    };
    let Ok(json) = serde_json::to_string_pretty(&file) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = write_atomic(&path, &json);
}

/// Deletes this game's own candidates file.
fn clear_candidates(root: &Path, folder: &str, variant: Option<&str>) {
    if let Some(p) = candidates_path(root, folder, variant) {
        let _ = std::fs::remove_file(p);
    }
}

fn read_candidates(root: &Path, folder: &str) -> Vec<RankedCandidate> {
    read_candidates_variant(root, folder, None)
}

fn read_candidates_variant(
    root: &Path,
    folder: &str,
    variant: Option<&str>,
) -> Vec<RankedCandidate> {
    candidates_path(root, folder, variant)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<CandidatesFile>(&t).ok())
        .map(|f| f.candidates)
        .unwrap_or_default()
}

/// Display name of a source (for messages to the user).
pub fn site_name(site: &str) -> &str {
    match site {
        "otomi" => "Otomi Games",
        "kimochi" => "Kimochi",
        "ryuu" => "RyuuGames",
        "f95" => "F95Zone",
        other => other,
    }
}

fn error_summary(errors: &[(String, ScrapeError)]) -> String {
    errors
        .iter()
        .map(|(s, e)| format!("{}: {e}", site_name(s)))
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Linked { site: String },
    NeedsChoice { candidates: usize },
    NotFound,
    Error(String),
}

/// Processes one game: refresh an existing link, otherwise search and link on `Sure`.
/// `Err` only if nothing could be written (read-only, game gone, ...).
pub fn process_game(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
) -> Result<Outcome, ScrapeError> {
    process_game_with(state, fetcher, game_id, false)
}

/// Like `process_game`; `fresh` skips the page cache (refresh at the user's request).
pub fn process_game_with(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    fresh: bool,
) -> Result<Outcome, ScrapeError> {
    let info = read_local(state, game_id)?;
    let sources = all_sources();
    // Only a primary-source link is refreshed here. A game with only supplementary
    // links (a promoted primary source) keeps those; the supplementary round refreshes them.
    // A game with only an image-source link counts as not linked: regular search.
    if info
        .linked
        .iter()
        .any(|l| Role::of_site(&l.site) != Role::Artwork)
    {
        let out = refresh_linked(state, fetcher, &sources, &info, fresh)?;
        // Every game should get an F95 link, even with another primary source.
        f95_side_search(state, fetcher, &sources, &info, fresh)?;
        return Ok(out);
    }
    let local = info.local();
    let searchable = search_sources(state);
    let (cands, all_errors) = gather(&local, &queries_for_info(&info), fetcher, &searchable, true);
    // F95 not logged in: skip silently, no error status.
    let errors: Vec<(String, ScrapeError)> = all_errors
        .iter()
        .filter(|(s, e)| !is_silent_error(s, e))
        .cloned()
        .collect();
    let list = ranked(&local, cands);
    // A game whose link the user removed is never automatically linked
    // again: the candidates are only kept for the choice dialog.
    let mut sure: Vec<&RankedCandidate> = list
        .iter()
        .filter(|r| r.confidence == "sure" && !info.unlinked)
        .collect();
    sure.sort_by_key(|r| preference(&r.candidate.site));
    // F95 was searched too (enabled and without error): the F95 candidates are kept next to the primary source.
    let f95_searched = f95_enabled(state) && !all_errors.iter().any(|(s, _)| s == F95_ID);
    let f95_cands: Vec<RankedCandidate> = list
        .iter()
        .filter(|r| r.candidate.site == F95_ID)
        .take(MAX_STORED_CANDIDATES)
        .cloned()
        .collect();
    let mut apply_errors: Vec<(String, ScrapeError)> = Vec::new();
    for r in sure {
        let Some(src) = source_by_id(&sources, &r.candidate.site) else {
            continue;
        };
        let opts = PageOpts {
            fresh,
            media: true,
            guard: Some(&local),
            auto: true,
        };
        match apply_page(state, fetcher, src, &r.candidate.url, &info.dir, opts) {
            Ok(_) => {
                clear_candidates(&info.root, &info.folder, None);
                if f95_searched {
                    if r.candidate.site == F95_ID || f95_cands.is_empty() {
                        clear_candidates(&info.root, &info.folder, Some(F95_VARIANT));
                    } else {
                        write_candidates(&info, &f95_cands, Some(F95_VARIANT));
                    }
                }
                return Ok(Outcome::Linked {
                    site: r.candidate.site.clone(),
                });
            }
            Err(e @ (ScrapeError::ReadOnly | ScrapeError::Library(_))) => return Err(e),
            // The page turned out not to fit: do not link, the candidates stay for the choice.
            Err(ScrapeError::Mismatch) => {}
            Err(e) => apply_errors.push((r.candidate.site.clone(), e)),
        }
    }
    if !apply_errors.is_empty() {
        let msg = error_summary(&apply_errors);
        set_status(
            state,
            &info.dir,
            State::Error,
            Some(msg.clone()),
            info.unlinked,
        )?;
        return Ok(Outcome::Error(msg));
    }
    if list.is_empty() {
        clear_candidates(&info.root, &info.folder, None);
    } else {
        let likely = list.iter().any(|r| r.confidence != "unlikely");
        let top: Vec<RankedCandidate> = list.into_iter().take(MAX_STORED_CANDIDATES).collect();
        // Weak candidates are kept too, so that the choice dialog can show them.
        write_candidates(&info, &top, None);
        if likely {
            let note = (!errors.is_empty()).then(|| error_summary(&errors));
            set_status(state, &info.dir, State::NeedsChoice, note, info.unlinked)?;
            return Ok(Outcome::NeedsChoice {
                candidates: top.len(),
            });
        }
    }
    if errors.is_empty() {
        set_status(state, &info.dir, State::NotFound, None, info.unlinked)?;
        Ok(Outcome::NotFound)
    } else {
        let msg = error_summary(&errors);
        set_status(
            state,
            &info.dir,
            State::Error,
            Some(msg.clone()),
            info.unlinked,
        )?;
        Ok(Outcome::Error(msg))
    }
}

/// Like `process_game_with`, but only the F95 side search (queue kind `F95Only`). Returns
/// `true` if an F95 link was added. A game without any link does not take part:
/// it gets F95 via the regular search.
pub fn process_f95_only(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    fresh: bool,
) -> Result<bool, ScrapeError> {
    let info = read_local(state, game_id)?;
    if info.linked.is_empty() {
        return Ok(false);
    }
    f95_side_search(state, fetcher, &all_sources(), &info, fresh)
}

/// Searches F95Zone only, for a game that already has another link but no F95 yet.
/// Certain: regular primary link with media (F95 has the highest preference). Otherwise: the candidates
/// go to `<gamefolder>.f95.json`; the status stays as it is. Silent if F95 is off, if the
/// user removed the link themselves or on a search error (no request at all to F95 without
/// `f95Enabled`). Searching goes via the F95 fetcher; page and images via `fetcher`.
fn f95_side_search(
    state: &AppState,
    fetcher: &dyn Fetcher,
    sources: &[Box<dyn Source>],
    info: &LocalInfo,
    fresh: bool,
) -> Result<bool, ScrapeError> {
    if info.unlinked
        || info.f95_unlinked
        || info.linked.iter().any(|l| l.site == F95_ID)
        || !f95_enabled(state)
    {
        return Ok(false);
    }
    let (Some(f95_fetcher), Some(src)) = (state.meta.f95_fetcher(), source_by_id(sources, F95_ID))
    else {
        return Ok(false);
    };
    let local = info.local();
    let only_f95: Vec<Box<dyn Source>> = vec![Box::new(F95)];
    let (cands, errors) = gather(
        &local,
        &queries_for_info(info),
        f95_fetcher.as_ref(),
        &only_f95,
        true,
    );
    // Search error (not logged in, verification, network): change nothing, try again later.
    if !errors.is_empty() {
        return Ok(false);
    }
    let list = ranked(&local, cands);
    if let Some(r) = list.iter().find(|r| r.confidence == "sure") {
        let opts = PageOpts {
            fresh,
            media: true,
            guard: Some(&local),
            auto: true,
        };
        match apply_page(state, fetcher, src, &r.candidate.url, &info.dir, opts) {
            Ok(_) => {
                clear_candidates(&info.root, &info.folder, Some(F95_VARIANT));
                return Ok(true);
            }
            Err(e @ (ScrapeError::ReadOnly | ScrapeError::Library(_))) => return Err(e),
            // Does not fit after all, or the page stalled: the candidates stay for the choice.
            Err(_) => {}
        }
    }
    if list.is_empty() {
        clear_candidates(&info.root, &info.folder, Some(F95_VARIANT));
    } else {
        let top: Vec<RankedCandidate> = list.into_iter().take(MAX_STORED_CANDIDATES).collect();
        write_candidates(info, &top, Some(F95_VARIANT));
    }
    Ok(false)
}

/// Puts every game with sources but without an F95 link in the queue, for F95 only (after a
/// successful F95 login). Games whose link the user removed do not take part.
/// No duplicates on repetition; returns the number of new jobs.
pub fn f95_backfill(state: &AppState) -> Result<usize, ScrapeError> {
    let (root, ids) = with_library(state, |lib| {
        if lib.read_only() {
            return Err(ScrapeError::ReadOnly);
        }
        let mut ids = Vec::new();
        for g in lib.games().map_err(lib_err)? {
            let Some(dir) = lib.game_dir(g.id).map_err(lib_err)? else {
                continue;
            };
            let Ok(Some(m)) = manifest::read_manifest(&dir) else {
                continue;
            };
            let unlinked = m
                .meta_status
                .as_ref()
                .is_some_and(|s| s.unlinked || s.unlinked_sites.iter().any(|x| x == F95_ID));
            if !m.sources.is_empty() && !m.sources.iter().any(|s| s.site == F95_ID) && !unlinked {
                ids.push(g.id);
            }
        }
        Ok((lib.root().to_path_buf(), ids))
    })?;
    let n = state.meta.enqueue_kind(&root, &ids, JobKind::F95Only);
    sync_queue(state);
    Ok(n)
}

/// Like `f95_backfill`, but at most once per library: after the first successful run
/// `<library>\.launcher\cache\scrape95_backfill.json` (timestamp) exists. Games that join later
/// get F95 via the regular search, so a second backfill is not needed. No marker on an
/// error (e.g. read-only), so that it can still happen later.
pub fn f95_backfill_once(state: &AppState) -> Result<usize, ScrapeError> {
    let root = with_library(state, |l| Ok(l.root().to_path_buf()))?;
    let marker = cache_dir(&root).join("f95_backfill.json");
    if marker.exists() {
        return Ok(0);
    }
    let n = f95_backfill(state)?;
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = write_atomic(&marker, &format!("{{\"doneAt\":{}}}", now()));
    Ok(n)
}

/// Refreshes all linked sources (least preferred first, so that the preferred source writes
/// last). If nothing succeeds, the error goes into `metaStatus`.
fn refresh_linked(
    state: &AppState,
    fetcher: &dyn Fetcher,
    sources: &[Box<dyn Source>],
    info: &LocalInfo,
    fresh: bool,
) -> Result<Outcome, ScrapeError> {
    // Primary sources only: supplementary and image links are refreshed by the supplementary round.
    let mut links: Vec<SourceLink> = info
        .linked
        .iter()
        .filter(|l| Role::of_site(&l.site) == Role::Main)
        .cloned()
        .collect();
    if links.is_empty() {
        // No primary source to refresh: the status stays as it is.
        let site = info.linked.first().map(|l| l.site.clone());
        return Ok(Outcome::Linked {
            site: site.unwrap_or_default(),
        });
    }
    links.sort_by_key(|l| std::cmp::Reverse(preference(&l.site)));
    let mut ok_site = None;
    let mut errors: Vec<(String, ScrapeError)> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    // F95Zone off: the link stays, nothing is fetched and the status does not change because of it.
    let settings = crate::settings::load(&state.settings_dir);
    let off = |site: &str| !settings.source_enabled(site);
    // Only the preferred site (which is actually fetched) supplies cover and screenshots;
    // the other linked sites only fill text fields.
    let media_site = links
        .iter()
        .filter(|l| !off(&l.site) && source_by_id(sources, &l.site).is_some())
        .min_by_key(|l| preference(&l.site))
        .map(|l| l.site.clone());
    let mut skipped: Option<String> = None;
    let mut login_skipped = false;
    for l in &links {
        if off(&l.site) {
            skipped = Some(l.site.clone());
            continue;
        }
        let Some(src) = source_by_id(sources, &l.site) else {
            unknown.push(l.site.clone());
            continue;
        };
        let opts = PageOpts {
            fresh,
            media: media_site.as_deref() == Some(l.site.as_str()),
            guard: None,
            auto: true,
        };
        match apply_page(state, fetcher, src, &l.url, &info.dir, opts) {
            Ok(_) => ok_site = Some(l.site.clone()),
            Err(e @ (ScrapeError::ReadOnly | ScrapeError::Library(_))) => return Err(e),
            // F95 not logged in: skip silently; an old error status from this disappears.
            Err(e) if is_silent_error(&l.site, &e) => {
                skipped = Some(l.site.clone());
                login_skipped = true;
            }
            Err(e) => errors.push((l.site.clone(), e)),
        }
    }
    if let Some(site) = ok_site {
        return Ok(Outcome::Linked { site });
    }
    if login_skipped && errors.is_empty() && unknown.is_empty() && info.status_is_error {
        set_status(state, &info.dir, State::Linked, None, false)?;
    }
    if errors.is_empty()
        && unknown.is_empty()
        && let Some(site) = skipped
    {
        return Ok(Outcome::Linked { site });
    }
    let mut msg = error_summary(&errors);
    if !unknown.is_empty() {
        if !msg.is_empty() {
            msg.push_str("; ");
        }
        msg.push_str(&tr("scrape.unknown_site", &[("site", &unknown.join(", "))]));
    }
    set_status(state, &info.dir, State::Error, Some(msg.clone()), false)?;
    Ok(Outcome::Error(msg))
}

// --- phase 6: supplementary and image sources ---

/// A not-linked game is only retried by "Supplement for all games" after this many
/// seconds.
const ENRICH_RETRY_SECS: i64 = 30 * 24 * 3600;

/// `<library>\.launcher\cache\scrape\enriched.json`: per game folder the time of the last attempt
/// with the supplementary sources.
pub(super) fn enriched_path(root: &Path) -> PathBuf {
    cache_dir(root).join("enriched.json")
}

pub(super) fn read_enriched(root: &Path) -> BTreeMap<String, i64> {
    std::fs::read_to_string(enriched_path(root))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Remembers the attempt. Only call for a writable library (the caller has had
/// `read_local` succeed, which refuses read-only).
fn note_enriched(root: &Path, folder: &str) {
    if !plain_media_name(folder) {
        return;
    }
    let mut map = read_enriched(root);
    map.insert(folder.to_string(), now());
    let Ok(json) = serde_json::to_string(&map) else {
        return;
    };
    let path = enriched_path(root);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = write_atomic(&path, &json);
}

/// What the supplementary round did for one game.
#[derive(Debug, Default)]
pub struct EnrichReport {
    /// Number of sources whose metadata was applied.
    pub applied: usize,
    /// Errors per source (without "nothing found", which is normal).
    pub errors: Vec<(String, ScrapeError)>,
}

/// Applies the metadata of a supplementary or image source. Only the images the
/// rules allow (no cover/logo/hero yet, not edited by the user) are downloaded.
/// `Ok(None)` if the user unlinked the source in the meantime.
fn apply_extra(
    state: &AppState,
    fetcher: &dyn Fetcher,
    src: &dyn MetaSource,
    dir: &Path,
    meta: &super::ScrapedMeta,
    auto: bool,
) -> Result<Option<ApplyReport>, ScrapeError> {
    with_library(state, |l| apply::prepare(l, dir))?;
    let cur = manifest::read_manifest(dir).ok().flatten();
    let prev = cur
        .as_ref()
        .and_then(|m| m.media.clone())
        .unwrap_or_default();
    let edited = |f: &str| {
        cur.as_ref()
            .is_some_and(|m| m.user_edited.iter().any(|u| u.eq_ignore_ascii_case(f)))
    };
    let mut want = meta.clone();
    // A fallback cover (copy of the first screenshot) counts as "no cover": a real cover may
    // replace it (merge guards the rest).
    let real_cover = prev.cover.is_some()
        && !(prev.cover_url.is_some() && prev.cover_url.as_ref() == prev.screenshot_urls.first());
    if real_cover || edited("cover") {
        want.cover = None;
    }
    if prev.logo.is_some() || edited("logo") {
        want.logo = None;
    }
    if prev.hero.is_some() || edited("hero") {
        want.hero = None;
    }
    if !prev.screenshots.is_empty() || edited("screenshots") || src.role() == Role::Artwork {
        want.screenshots.clear();
    }
    let dl = apply::download_media_reusing(dir, &want, fetcher, src.image_hosts(), &prev);
    let _edit = relock(&state.meta.edit);
    // Automatic: do not record if the user unlinked in the meantime; manual linking is allowed.
    let gone = auto
        && manifest::read_manifest(dir)
            .ok()
            .flatten()
            .and_then(|m| m.meta_status)
            .is_some_and(|s| s.unlinked || s.unlinked_sites.iter().any(|x| x == src.id()));
    if gone {
        let fresh: Vec<String> = dl
            .cover
            .iter()
            .chain(&dl.logo)
            .chain(&dl.hero)
            .chain(&dl.screenshots)
            .cloned()
            .collect();
        apply::remove_own_media(dir, &fresh);
        return Ok(None);
    }
    with_library(state, |l| apply::commit(l, dir, meta, &dl)).map(Some)
}

/// One source for one game: first directly (ids), then refresh an existing link, then
/// search; only a certain hit is applied, doubt is not kept.
fn enrich_one(
    state: &AppState,
    fetcher: &dyn Fetcher,
    src: &dyn MetaSource,
    info: &LocalInfo,
) -> Result<Option<ApplyReport>, ScrapeError> {
    let local = info.local();
    let id = src.id();
    let mut meta = if let Some(r) = src.direct(&local, &info.external_ids, fetcher) {
        r?
    } else if let Some(link) = info.linked.iter().find(|l| l.site == id) {
        let c = Candidate {
            site: id.to_string(),
            title: info.title.clone(),
            url: link.url.clone(),
            thumb: None,
            developer: None,
            version: None,
            rj_code: None,
            raw_title: None,
        };
        src.fetch(&c, fetcher)?
    } else {
        let cands = src.search(&local, fetcher)?;
        let Some((c, _, _)) = matching::rank(&local, cands)
            .into_iter()
            .find(|r| r.2 == Confidence::Sure)
        else {
            return Ok(None);
        };
        src.fetch(&c, fetcher)?
    };
    meta.site = id.to_string();
    if !src.owns_url(&meta.url) {
        return Err(ScrapeError::Network(tr("scrape.redirect_foreign", &[])));
    }
    apply_extra(state, fetcher, src, &info.dir, &meta, true)
}

/// Puts the errors of the supplementary round in `metaStatus.enrichMessage` (a separate field: the
/// message of the primary source or the F95 side search in `message` is left alone). Without errors
/// an earlier message from this round disappears.
fn note_errors(
    state: &AppState,
    dir: &Path,
    errors: &[(String, ScrapeError)],
) -> Result<(), ScrapeError> {
    let new = Some(error_summary(errors)).filter(|s| !s.is_empty());
    let Some(st) = manifest::read_manifest(dir)
        .ok()
        .flatten()
        .and_then(|m| m.meta_status)
    else {
        return Ok(());
    };
    if new == st.enrich_message {
        return Ok(());
    }
    let _edit = relock(&state.meta.edit);
    edit_manifest_with(dir, |m| {
        if let Some(s) = m.meta_status.as_mut() {
            s.enrich_message = new;
        }
    })
    .map_err(lib_err)
}

/// The supplementary and image sources in `sources` for one game, after the primary source:
/// supplementary (dlsite..bangumi) first, then images (sgdb). An error on one source does not stop the
/// others. Only a read-only library or a vanished game (when reading the
/// local data) gives `Err`; library errors per source are reported per source.
pub fn enrich_with(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    sources: &[Box<dyn MetaSource>],
) -> Result<EnrichReport, ScrapeError> {
    let mut report = EnrichReport::default();
    let mut extra: Vec<&dyn MetaSource> = sources
        .iter()
        .map(|s| s.as_ref())
        .filter(|s| s.role() != Role::Main)
        .collect();
    let first = read_local(state, game_id)?;
    if extra.is_empty() || first.unlinked {
        return Ok(report);
    }
    extra.sort_by_key(|s| (s.role() == Role::Artwork, preference(s.id())));
    for src in extra {
        // Read again: the previous source may have added links and ids.
        let info = read_local(state, game_id)?;
        if info.unlinked || info.unlinked_sites.iter().any(|s| s == src.id()) {
            continue;
        }
        match enrich_one(state, fetcher, src, &info) {
            Ok(Some(_)) => report.applied += 1,
            Ok(None) | Err(ScrapeError::NotFound | ScrapeError::Mismatch) => {}
            Err(e @ ScrapeError::ReadOnly) => return Err(e),
            // A library error (e.g. write failed) also belongs to this source; the rest continues.
            Err(e) => report.errors.push((src.id().to_string(), e)),
        }
    }
    note_enriched(&first.root, &first.folder);
    note_errors(state, &first.dir, &report.errors)?;
    Ok(report)
}

/// Like `enrich_with`, with the sources the settings have enabled.
pub fn enrich(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
) -> Result<EnrichReport, ScrapeError> {
    let sources = registry(&crate::settings::load(&state.settings_dir));
    enrich_with(state, fetcher, game_id, &sources)
}

/// `meta_enrich_all`: queues every game with a link (`linked`) or without an attempt in the last
/// 30 days; a linked game for the supplementary sources only, another one
/// fully. Games whose link the user removed do not take part. Never runs
/// on its own; only via this command. Returns the number of new jobs.
pub fn enrich_all(state: &AppState) -> Result<usize, ScrapeError> {
    let settings = crate::settings::load(&state.settings_dir);
    if registry(&settings).iter().all(|s| s.role() == Role::Main) {
        return Ok(0);
    }
    queue_enrichment(state)
}

/// The scheduling of `enrich_all`, regardless of which sources are enabled.
fn queue_enrichment(state: &AppState) -> Result<usize, ScrapeError> {
    let (root, linked, other) = with_library(state, |lib| {
        if lib.read_only() {
            return Err(ScrapeError::ReadOnly);
        }
        let at = now();
        let tried = read_enriched(lib.root());
        let (mut linked, mut other) = (Vec::new(), Vec::new());
        for g in lib.games().map_err(lib_err)? {
            let Some(dir) = lib.game_dir(g.id).map_err(lib_err)? else {
                continue;
            };
            let Ok(Some(m)) = manifest::read_manifest(&dir) else {
                continue;
            };
            if m.meta_status.as_ref().is_some_and(|s| s.unlinked) {
                continue;
            }
            if m.sources
                .iter()
                .any(|s| Role::of_site(&s.site) != Role::Artwork)
            {
                linked.push(g.id);
                continue;
            }
            let folder = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if tried
                .get(&folder)
                .is_none_or(|t| at - *t >= ENRICH_RETRY_SECS)
            {
                other.push(g.id);
            }
        }
        Ok((lib.root().to_path_buf(), linked, other))
    })?;
    let n = state.meta.enqueue_kind(&root, &linked, JobKind::Enrich)
        + state.meta.enqueue_kind(&root, &other, JobKind::Full);
    sync_queue(state);
    Ok(n)
}

/// Pauses or resumes the queue; the state survives a restart.
pub fn set_queue_paused(state: &AppState, paused: bool) {
    ensure_queue_loaded(state);
    state.meta.set_paused(paused);
    sync_queue(state);
}

/// `meta_search_site`: manual search on one source (even if it is off), ranked against
/// the local game.
pub fn search_site(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    site: &str,
    query: Option<&str>,
) -> Result<SearchResult, ScrapeError> {
    let info = read_local(state, game_id)?;
    let settings = crate::settings::load(&state.settings_dir);
    if site == F95_ID && !settings.f95_enabled {
        return Err(ScrapeError::Library(format!(
            "{F95_DISABLED_CODE} {}",
            tr("scrape.f95_disabled", &[])
        )));
    }
    let all = registry_all(&settings);
    let Some(src) = all.iter().find(|s| s.id() == site) else {
        return Err(ScrapeError::Library(tr(
            "scrape.unknown_site",
            &[("site", site)],
        )));
    };
    let q = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .unwrap_or(&info.title)
        .to_string();
    let mut asked = info.local();
    asked.title = &q;
    let cands = src.search(&asked, fetcher)?;
    let mut list = ranked(&info.local(), cands);
    list.truncate(MAX_SEARCH_RESULTS);
    Ok(SearchResult {
        candidates: list,
        errors: Vec::new(),
    })
}

/// `source_test`: one cheap request to the source (the "Test" button in the settings).
pub fn test_source(state: &AppState, fetcher: &dyn Fetcher, site: &str) -> Result<(), ScrapeError> {
    let settings = crate::settings::load(&state.settings_dir);
    // Without `f95Enabled` no request at all goes to F95Zone.
    if site == F95_ID && !settings.f95_enabled {
        return Err(ScrapeError::Library(format!(
            "{F95_DISABLED_CODE} {}",
            tr("scrape.f95_disabled", &[])
        )));
    }
    let all = registry_all(&settings);
    let Some(src) = all.iter().find(|s| s.id() == site) else {
        return Err(ScrapeError::Library(tr(
            "scrape.unknown_site",
            &[("site", site)],
        )));
    };
    src.test(fetcher)
}

/// A site that failed during manual search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteError {
    pub site: String,
    /// Error message, possibly with `[CODE]` prefix (such as `[LOGIN_REQUIRED]`).
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub candidates: Vec<RankedCandidate>,
    /// Sites where the search failed (the rest of the results are still valid).
    pub errors: Vec<SiteError>,
}

/// Manual search (`meta_search`): all sources, merged and ranked, plus the errors
/// per site. If no site succeeds, the first error.
pub fn search(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    query: Option<&str>,
) -> Result<SearchResult, ScrapeError> {
    let info = read_local(state, game_id)?;
    let sources = search_sources(state);
    let queries = match query.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => vec![q.to_string()],
        None => queries_for_info(&info),
    };
    let (cands, errors) = gather(&info.local(), &queries, fetcher, &sources, false);
    if cands.is_empty()
        && errors.len() == sources.len()
        && let Some((_, e)) = errors.first()
    {
        return Err(e.clone());
    }
    let mut list = ranked(&info.local(), cands);
    list.truncate(MAX_SEARCH_RESULTS);
    Ok(SearchResult {
        candidates: list,
        errors: errors
            .into_iter()
            .map(|(site, e)| SiteError {
                site,
                message: code_msg(&e),
            })
            .collect(),
    })
}

/// `meta_link`: apply and link the page `url` (must be from a known site).
pub fn link_url(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    url: &str,
) -> Result<ApplyReport, String> {
    let sources = all_sources();
    let url = url.trim();
    if !url.to_ascii_lowercase().starts_with("https://") {
        return Err(format!(
            "{URL_UNKNOWN_CODE} {}",
            tr("scrape.url_https", &[])
        ));
    }
    let Some(src) = sources.iter().find(|s| s.owns_url(url)) else {
        // Not a phase 5 site: another source from the registry (supplementary or images).
        return link_extra(state, fetcher, game_id, url);
    };
    if src.id() == "f95" && !f95_enabled(state) {
        return Err(format!(
            "{F95_DISABLED_CODE} {}",
            tr("scrape.f95_disabled", &[])
        ));
    }
    let info = read_local(state, game_id).map_err(|e| code_msg(&e))?;
    // Manual linking by the user: no title check, but always a fresh page.
    let opts = PageOpts {
        fresh: true,
        media: true,
        guard: None,
        auto: false,
    };
    let rep =
        apply_page(state, fetcher, src.as_ref(), url, &info.dir, opts).map_err(|e| code_msg(&e))?;
    clear_candidates(&info.root, &info.folder, None);
    // Manually linked to F95: the F95 side candidates are outdated.
    if src.id() == F95_ID {
        clear_candidates(&info.root, &info.folder, Some(F95_VARIANT));
    }
    Ok(rep)
}

/// Manually link to a page of a supplementary or image source: fetch via that
/// source and apply according to that source's role (only empty fields, add tags).
fn link_extra(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    url: &str,
) -> Result<ApplyReport, String> {
    let all = registry_all(&crate::settings::load(&state.settings_dir));
    link_extra_with(state, fetcher, game_id, url, &all)
}

fn link_extra_with(
    state: &AppState,
    fetcher: &dyn Fetcher,
    game_id: i64,
    url: &str,
    all: &[Box<dyn MetaSource>],
) -> Result<ApplyReport, String> {
    let Some(src) = all.iter().find(|s| s.owns_url(url)) else {
        return Err(format!(
            "{URL_UNKNOWN_CODE} {}",
            tr("scrape.url_unknown", &[])
        ));
    };
    let info = read_local(state, game_id).map_err(|e| code_msg(&e))?;
    let c = Candidate {
        site: src.id().to_string(),
        title: info.title.clone(),
        url: url.to_string(),
        thumb: None,
        developer: None,
        version: None,
        rj_code: None,
        raw_title: None,
    };
    let mut meta = src.fetch(&c, fetcher).map_err(|e| code_msg(&e))?;
    meta.site = src.id().to_string();
    if !src.owns_url(&meta.url) {
        return Err(code_msg(&ScrapeError::Network(tr(
            "scrape.redirect_foreign",
            &[],
        ))));
    }
    let rep = apply_extra(state, fetcher, src.as_ref(), &info.dir, &meta, false)
        .map_err(|e| code_msg(&e))?
        .unwrap_or_default();
    clear_candidates(&info.root, &info.folder, None);
    Ok(rep)
}

fn is_field(f: &str) -> bool {
    FIELDS.contains(&f)
}

fn bad_field() -> ScrapeError {
    ScrapeError::Library(tr("scrape.bad_field", &[]))
}

fn clean_text(s: &str, max: usize) -> Result<Option<String>, ScrapeError> {
    let t: String = s
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let t = t.trim().to_string();
    if t.chars().count() > max {
        return Err(ScrapeError::Library(tr("scrape.value_too_long", &[])));
    }
    Ok((!t.is_empty()).then_some(t))
}

/// `meta_set_field`: own value for `description`, `tags` or `developer`; the field goes into
/// `userEdited`, so that scrapers no longer overwrite it. An empty value clears the field.
pub fn set_field(
    state: &AppState,
    game_id: i64,
    field: &str,
    value: &serde_json::Value,
) -> Result<(), ScrapeError> {
    if !is_field(field) {
        return Err(bad_field());
    }
    enum V {
        Text(Option<String>),
        Tags(Vec<String>),
    }
    let v = match (field, value) {
        ("tags", serde_json::Value::Array(a)) => {
            let mut tags: Vec<String> = Vec::new();
            for t in a {
                let s = t.as_str().ok_or_else(bad_field)?;
                if let Some(s) = clean_text(s, 60)?
                    && !tags.iter().any(|x| x.eq_ignore_ascii_case(&s))
                {
                    tags.push(s);
                }
            }
            if tags.len() > 100 {
                return Err(ScrapeError::Library(tr("scrape.value_too_long", &[])));
            }
            V::Tags(tags)
        }
        ("tags", _) => return Err(bad_field()),
        (f, serde_json::Value::String(s)) => V::Text(clean_text(
            s,
            if f == "description" { 20_000 } else { 200 },
        )?),
        (_, serde_json::Value::Null) => V::Text(None),
        _ => return Err(bad_field()),
    };
    let dir = read_local(state, game_id)?.dir;
    let _edit = relock(&state.meta.edit);
    with_library(state, |l| apply::prepare(l, &dir))?;
    let field = field.to_string();
    edit_manifest_with(&dir, |m| {
        match (field.as_str(), v) {
            ("description", V::Text(t)) => m.description = t,
            ("developer", V::Text(t)) => m.developer = t,
            ("tags", V::Tags(t)) => m.tags = t,
            _ => {}
        }
        if !m.user_edited.iter().any(|f| f.eq_ignore_ascii_case(&field)) {
            m.user_edited.push(field.clone());
        }
    })
    .map_err(lib_err)?;
    // The index (tags, developer for list and search) follows the edit.
    with_library(state, |l| l.sync_cover(&dir).map_err(lib_err))
}

/// `meta_reset_field`: removes the field from `userEdited`; the value stays until the next
/// refresh puts something in its place.
pub fn reset_field(state: &AppState, game_id: i64, field: &str) -> Result<(), ScrapeError> {
    if !is_field(field) {
        return Err(bad_field());
    }
    let dir = read_local(state, game_id)?.dir;
    let _edit = relock(&state.meta.edit);
    with_library(state, |l| apply::prepare(l, &dir))?;
    edit_manifest_with(&dir, |m| {
        m.user_edited.retain(|f| !f.eq_ignore_ascii_case(field));
    })
    .map_err(lib_err)?;
    with_library(state, |l| l.sync_cover(&dir).map_err(lib_err))
}

/// `meta_unlink`: removes the link with `site`. For a primary source (f95, kimochi, otomi,
/// ryuu) texts, tags and own images stay; for a supplementary or
/// image source the fields, tags, ids and own images that came from that site go away
/// (except what the user edited).
/// With no sources left the status becomes `notFound` with an explanation, so that no outdated
/// `linked` remains.
pub fn unlink(state: &AppState, game_id: i64, site: &str) -> Result<(), ScrapeError> {
    let info = read_local(state, game_id)?;
    let _edit = relock(&state.meta.edit);
    with_library(state, |l| apply::prepare(l, &info.dir))?;
    let at = now();
    let own_media = edit_manifest_with(&info.dir, |m| {
        // Removes the link, plus the fields, tags and images that came from that site
        // (except what the user edited); `latestVersion` follows the remaining sources.
        let own_media = merge::unlink_site(m, site);
        if m.sources.is_empty() {
            m.meta_status = Some(MetaStatus {
                state: State::NotFound,
                checked_at: at,
                message: Some(tr("scrape.unlinked", &[])),
                unlinked: true,
                unlinked_sites: Vec::new(),
                enrich_message: None,
            });
        } else {
            // One site unlinked (other sources remain): it never comes back on its own, not
            // via the supplementary sources either (F95: not via the F95 side search either).
            match m.meta_status.as_mut() {
                Some(st) => {
                    if !st.unlinked_sites.iter().any(|s| s == site) {
                        st.unlinked_sites.push(site.to_string());
                    }
                }
                None => {
                    m.meta_status = Some(MetaStatus {
                        state: State::Linked,
                        checked_at: at,
                        message: None,
                        unlinked: false,
                        unlinked_sites: vec![site.to_string()],
                        enrich_message: None,
                    });
                }
            }
        }
        own_media
    })
    .map_err(lib_err)?;
    // Own files from the manifest: no journal needed.
    apply::remove_own_media(&info.dir, &own_media);
    // F95 unlinked: the stored F95 candidates are outdated.
    if site == F95_ID {
        clear_candidates(&info.root, &info.folder, Some(F95_VARIANT));
    }
    // `hasF95` follows the links.
    with_library(state, |l| l.sync_cover(&info.dir).map_err(lib_err))
}

/// `meta_clear`: "Clear metadata". Removes the own media files (only what is in `media`),
/// clears description, tags and developer that the user did not edit, and
/// also `latestVersion` and all sources. Status becomes `notFound` with `unlinked`, so that it is not
/// automatically linked again.
pub fn clear_metadata(state: &AppState, game_id: i64) -> Result<(), ScrapeError> {
    let info = read_local(state, game_id)?;
    state.meta.remove(game_id);
    let _edit = relock(&state.meta.edit);
    with_library(state, |l| apply::prepare(l, &info.dir))?;
    let at = now();
    let old_media = edit_manifest_with(&info.dir, |m| {
        let keep = |m: &manifest::GameManifest, f: &str| {
            m.user_edited.iter().any(|u| u.eq_ignore_ascii_case(f))
        };
        if !keep(m, "description") {
            m.description = None;
        }
        if !keep(m, "tags") {
            m.tags.clear();
        }
        if !keep(m, "developer") {
            m.developer = None;
        }
        if !keep(m, "publisher") {
            m.publisher = None;
        }
        if !keep(m, "released") {
            m.released = None;
        }
        if !keep(m, "rating") {
            m.rating = None;
        }
        if !keep(m, "ageRating") {
            m.age_rating = None;
        }
        if !keep(m, "altTitles") {
            m.alt_titles.clear();
        }
        // The title goes back to the placeholder if a source set it.
        if let Some(site) = m.field_sources.get("title").cloned() {
            merge::restore_title(m, &site);
        }
        // Ids without provenance (from the folder name) stay.
        let ids = std::mem::take(&mut m.field_sources);
        m.external_ids
            .retain(|k, _| !ids.contains_key(&format!("externalIds.{k}")));
        m.tag_sources.clear();
        m.latest_version = None;
        m.sources.clear();
        m.meta_status = Some(MetaStatus {
            state: State::NotFound,
            checked_at: at,
            message: Some(tr("scrape.cleared", &[])),
            unlinked: true,
            unlinked_sites: Vec::new(),
            enrich_message: None,
        });
        m.media.take()
    })
    .map_err(lib_err)?;
    if let Some(media) = old_media {
        // Own files from the manifest, so no journal needed; the safe removal
        // checks regular names, no symlinks or junctions.
        let names: Vec<String> = media
            .cover
            .into_iter()
            .chain(media.logo)
            .chain(media.hero)
            .chain(media.screenshots)
            .collect();
        apply::remove_own_media(&info.dir, &names);
    }
    clear_candidates(&info.root, &info.folder, None);
    clear_candidates(&info.root, &info.folder, Some(F95_VARIANT));
    with_library(state, |l| l.sync_cover(&info.dir).map_err(lib_err))
}

/// Everything the UI wants to know about a game's metadata.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaInfo {
    pub state: Option<State>,
    pub checked_at: Option<i64>,
    pub message: Option<String>,
    pub sources: Vec<SourceLink>,
    pub candidates: Vec<RankedCandidate>,
    pub latest_version: Option<String>,
    /// The site that named `latest_version`.
    pub latest_version_site: Option<String>,
    pub update_available: bool,
    pub user_edited: Vec<String>,
    /// Provenance per field: field name (or `externalIds.<key>`) -> site id.
    pub field_sources: std::collections::BTreeMap<String, String>,
    /// Provenance per tag: site id -> the tags that site contributed.
    pub tag_sources: std::collections::BTreeMap<String, Vec<String>>,
    pub queued: bool,
    /// The worker is processing this game now.
    pub running: bool,
    /// The user removed the link themselves.
    pub unlinked: bool,
    pub read_only: bool,
    /// The supplementary fields (phase 6), shown read-only in the Info tab.
    pub extra: MetaExtra,
}

/// Fields that mostly come from the supplementary sources. Provenance is in `field_sources`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaExtra {
    pub publisher: Option<String>,
    pub released: Option<String>,
    pub rating: Option<u8>,
    pub age_rating: Option<String>,
    pub alt_titles: Vec<String>,
    pub external_ids: std::collections::BTreeMap<String, String>,
    pub has_logo: bool,
    pub has_hero: bool,
}

/// Short metadata state of one game, for lists ("Recently added").
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaBrief {
    pub game_id: i64,
    pub state: Option<State>,
    pub queued: bool,
    pub running: bool,
}

/// One call for multiple games; games that no longer exist are left out.
pub fn briefs(state: &AppState, game_ids: &[i64]) -> Vec<MetaBrief> {
    game_ids
        .iter()
        .filter_map(|&id| {
            status(state, id).ok().map(|i| MetaBrief {
                game_id: id,
                state: i.state,
                queued: i.queued,
                running: i.running,
            })
        })
        .collect()
}

pub fn status(state: &AppState, game_id: i64) -> Result<MetaInfo, ScrapeError> {
    let queued = state.meta.is_queued(game_id);
    let running = state.meta.is_running(game_id);
    with_library(state, |lib| {
        let dir = lib
            .game_dir(game_id)
            .map_err(lib_err)?
            .ok_or_else(game_not_found)?;
        let m = manifest::read_manifest(&dir)
            .map_err(lib_err)?
            .ok_or_else(game_not_found)?;
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let st = m.meta_status.clone();
        let shows_candidates = st
            .as_ref()
            .is_some_and(|s| matches!(s.state, State::NeedsChoice | State::NotFound));
        let extra = MetaExtra {
            publisher: m.publisher.clone(),
            released: m.released.clone(),
            rating: m.rating,
            age_rating: m.age_rating.clone(),
            alt_titles: m.alt_titles.clone(),
            external_ids: m.external_ids.clone(),
            has_logo: m.media.as_ref().is_some_and(|x| x.logo.is_some()),
            has_hero: m.media.as_ref().is_some_and(|x| x.hero.is_some()),
        };
        Ok(MetaInfo {
            extra,
            state: st.as_ref().map(|s| s.state),
            checked_at: st.as_ref().map(|s| s.checked_at),
            unlinked: st.as_ref().is_some_and(|s| s.unlinked),
            message: st.and_then(|s| match (s.message, s.enrich_message) {
                (Some(a), Some(b)) => Some(format!("{a}; {b}")),
                (a, b) => a.or(b),
            }),
            running,
            candidates: if shows_candidates {
                read_candidates(lib.root(), &folder)
            } else {
                Vec::new()
            },
            update_available: update_available(&m),
            latest_version_site: m
                .sources
                .iter()
                .filter(|s| s.version.is_some() && s.version == m.latest_version)
                .min_by_key(|s| preference(&s.site))
                .map(|s| s.site.clone()),
            latest_version: m.latest_version,
            user_edited: m.user_edited,
            field_sources: m.field_sources,
            tag_sources: m.tag_sources,
            sources: m.sources,
            queued,
            read_only: lib.read_only(),
        })
    })
}

/// The F95 candidates (`<gamefolder>.f95.json`) of a game that already has another primary source;
/// empty if there are none. For the notice "not yet linked to F95".
pub fn f95_candidates(state: &AppState, game_id: i64) -> Result<Vec<RankedCandidate>, ScrapeError> {
    with_library(state, |lib| {
        let dir = lib
            .game_dir(game_id)
            .map_err(lib_err)?
            .ok_or_else(game_not_found)?;
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(read_candidates_variant(
            lib.root(),
            &folder,
            Some(F95_VARIANT),
        ))
    })
}

/// This many seconds after a `notFound`/`needsChoice`, `scan_all` does not search again.
const RESCAN_AFTER_SECS: i64 = 7 * 24 * 3600;

/// Queues every game without a linked source; returns the number of new jobs. Games
/// whose link the user removed, and games that turned out `notFound` or
/// `needsChoice` in the last 7 days, are skipped.
pub fn scan_all(state: &AppState) -> Result<usize, ScrapeError> {
    let (root, ids) = with_library(state, |lib| {
        if lib.read_only() {
            return Err(ScrapeError::ReadOnly);
        }
        let at = now();
        let mut ids = Vec::new();
        for g in lib.games().map_err(lib_err)? {
            let Some(dir) = lib.game_dir(g.id).map_err(lib_err)? else {
                continue;
            };
            let Ok(Some(m)) = manifest::read_manifest(&dir) else {
                continue;
            };
            // Only an image-source link (sgdb) does not count as linked.
            if m.sources
                .iter()
                .any(|s| Role::of_site(&s.site) != Role::Artwork)
            {
                continue;
            }
            let skip = m.meta_status.as_ref().is_some_and(|s| {
                s.unlinked
                    || (matches!(s.state, State::NotFound | State::NeedsChoice)
                        && at - s.checked_at < RESCAN_AFTER_SECS)
            });
            if !skip {
                ids.push(g.id);
            }
        }
        Ok((lib.root().to_path_buf(), ids))
    })?;
    let n = state.meta.enqueue(&root, &ids);
    sync_queue(state);
    Ok(n)
}

/// `meta_scan_stop`: empties the queue (a running game is still finished).
pub fn stop_scan(state: &AppState) {
    state.meta.clear();
    // The empty queue file replaces the old one (even an unreadable one); do not read it again.
    if let Some((root, _)) = open_root(state) {
        *relock(&state.meta.loaded) = Some(root);
    }
    sync_queue(state);
}

/// Processes the next job. `false` if the queue was empty. A job of another
/// library than the one now open is skipped.
pub fn run_next(state: &AppState, ui: &dyn MetaUi) -> bool {
    // Do not start while the organizer is busy; the job stays in the queue and the worker is
    // woken when the organizer is done (`OrganizerBusy::drop`).
    if state.organizer_busy.load(Ordering::SeqCst) {
        return false;
    }
    ensure_queue_loaded(state);
    let Some((job_root, id, kind)) = state.meta.take() else {
        return false;
    };
    let root = lock(state)
        .ok()
        .and_then(|g| g.as_ref().map(|l| l.root().to_path_buf()))
        .filter(|r| *r == job_root);
    if let Some(root) = root {
        *relock(&state.meta.running) = Some(id);
        struct Reset<'a>(&'a Mutex<Option<i64>>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                *relock(self.0) = None;
            }
        }
        let _reset = Reset(&state.meta.running);
        let fresh = state.meta.take_fresh(id);
        match state.meta.fetcher_for(&root) {
            Ok(f) => {
                let res = match kind {
                    // Primary source first, then the supplementary and image sources.
                    JobKind::Full => process_game_with(state, f.as_ref(), id, fresh)
                        .and_then(|_| enrich(state, f.as_ref(), id))
                        .map(|_| true),
                    JobKind::F95Only => process_f95_only(state, f.as_ref(), id, fresh),
                    JobKind::Enrich => {
                        enrich(state, f.as_ref(), id).map(|r| r.applied > 0 || !r.errors.is_empty())
                    }
                };
                match res {
                    // An F95Only job that found nothing changes nothing: no refresh needed.
                    Ok(changed) => {
                        if changed {
                            ui.changed(id);
                        }
                    }
                    // Read-only or game vanished: nothing done.
                    Err(e) => eprintln!("metadata: {e}"),
                }
            }
            Err(e) => eprintln!("metadata: {e}"),
        }
    }
    let (done, total) = state.meta.finish_one();
    sync_queue(state);
    ui.progress(done, total);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::game_json;
    use crate::manifest::read_manifest;
    use crate::model::Engine;
    use std::fs;

    fn fixture(rel: &str) -> String {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("scrape")
            .join(rel);
        fs::read_to_string(p).unwrap()
    }

    const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

    /// Fake fetcher with fixed responses per URL prefix; each call (optionally) checks
    /// that the library lock is free.
    struct Fake {
        routes: Vec<(String, Result<String, ScrapeError>)>,
        calls: Mutex<Vec<String>>,
        probe: Mutex<Option<Arc<AppState>>>,
        lock_free: Mutex<Vec<bool>>,
        images: bool,
        /// Fixed final URL after "redirects".
        final_url: Option<String>,
        /// Blocks `get_bytes` until `release` (sets `entered` first).
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
        entered: Arc<std::sync::atomic::AtomicBool>,
        /// URLs requested via `get_bytes`.
        byte_calls: Mutex<Vec<String>>,
        /// URLs requested via `get_text_fresh`.
        fresh_calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(routes: Vec<(&str, Result<String, ScrapeError>)>) -> Fake {
            Fake {
                routes: routes
                    .into_iter()
                    .map(|(a, b)| (a.to_string(), b))
                    .collect(),
                calls: Mutex::new(Vec::new()),
                probe: Mutex::new(None),
                lock_free: Mutex::new(Vec::new()),
                images: true,
                final_url: None,
                gate: None,
                entered: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                byte_calls: Mutex::new(Vec::new()),
                fresh_calls: Mutex::new(Vec::new()),
            }
        }
        fn note(&self, url: &str) {
            self.calls.lock().unwrap().push(url.to_string());
            if let Some(st) = self.probe.lock().unwrap().as_ref() {
                self.lock_free
                    .lock()
                    .unwrap()
                    .push(st.library.try_lock().is_ok());
            }
        }
        fn count(&self, prefix: &str) -> usize {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.starts_with(prefix))
                .count()
        }
    }

    impl Fetcher for Fake {
        fn get_text(&self, url: &str, _: usize) -> Result<String, ScrapeError> {
            self.note(url);
            self.routes
                .iter()
                .find(|(p, _)| url.starts_with(p.as_str()))
                .map(|(_, r)| r.clone())
                .unwrap_or(Err(ScrapeError::NotFound))
        }
        fn get_text_with_url(
            &self,
            url: &str,
            max: usize,
        ) -> Result<(String, String), ScrapeError> {
            let t = self.get_text(url, max)?;
            Ok((t, self.final_url.clone().unwrap_or_else(|| url.to_string())))
        }
        fn get_text_fresh(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
            self.fresh_calls.lock().unwrap().push(url.to_string());
            self.get_text_with_url(url, max)
        }
        fn get_bytes(&self, url: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            self.note(url);
            self.byte_calls.lock().unwrap().push(url.to_string());
            if let Some(g) = &self.gate {
                self.entered
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let (m, cv) = &**g;
                let guard = m.lock().unwrap();
                let (_g, to) = cv
                    .wait_timeout_while(guard, Duration::from_secs(20), |open| !*open)
                    .unwrap();
                assert!(!to.timed_out(), "poort niet geopend");
            }
            if self.images {
                Ok((PNG.to_vec(), "image/png".into()))
            } else {
                Err(ScrapeError::NotFound)
            }
        }
    }

    struct Lab {
        _d: tempfile::TempDir,
        state: Arc<AppState>,
        root: PathBuf,
    }

    fn lab(games: &[&str]) -> Lab {
        let host = "pc-a";
        let d = tempfile::tempdir().unwrap();
        for g in games {
            let dir = d.path().join("common").join(g);
            fs::create_dir_all(dir.join("1.0")).unwrap();
            fs::write(dir.join("1.0").join("Game.exe"), b"x").unwrap();
            fs::write(
                dir.join("game.json"),
                game_json(g, g, "1.0", Engine::Unknown),
            )
            .unwrap();
        }
        let mut lib = Library::open(d.path(), host).unwrap();
        if !lib.read_only() {
            lib.rescan().unwrap();
        }
        let cfg = d.path().join("cfg");
        let state = Arc::new(AppState::new(cfg, Some(lib), None));
        let root = d.path().to_path_buf();
        Lab { _d: d, state, root }
    }

    #[test]
    fn busy_organizer_pauses_the_scraper_and_user_commands() {
        let l = lab(&["Alpha"]);
        struct Quiet;
        impl MetaUi for Quiet {
            fn changed(&self, _: i64) {}
            fn progress(&self, _: usize, _: usize) {}
        }
        let id = gid(&l, "Alpha");
        l.state.meta.enqueue(&l.root, &[id]);
        l.state.organizer_busy.store(true, Ordering::SeqCst);
        // The worker takes nothing from the queue.
        assert!(!run_next(&l.state, &Quiet));
        assert!(l.state.meta.is_queued(id));
        // User actions (link, search, fields, clear) refuse with "busy".
        let busy = tr("scrape.library", &[("error", &tr("org.busy", &[]))]);
        assert_eq!(read_local(&l.state, id).err().unwrap().to_string(), busy);
        assert!(unlink(&l.state, id, "otomi").is_err());
        assert!(clear_metadata(&l.state, id).is_err());
        l.state.organizer_busy.store(false, Ordering::SeqCst);
        assert!(read_local(&l.state, id).is_ok());
    }

    #[test]
    fn rj_code_falls_back_to_external_ids_after_a_rename() {
        let l = lab(&["Ojisan Escape"]);
        let id = gid(&l, "Ojisan Escape");
        edit_manifest_with(&l.root.join("common").join("Ojisan Escape"), |m| {
            m.external_ids.insert("rj".into(), "rj01386981".into());
        })
        .unwrap();
        assert_eq!(
            read_local(&l.state, id).unwrap().rj_code.as_deref(),
            Some("RJ01386981")
        );
    }

    fn gid(l: &Lab, folder: &str) -> i64 {
        lock(&l.state)
            .unwrap()
            .as_ref()
            .unwrap()
            .game_id_by_folder(folder)
            .unwrap()
            .unwrap()
    }

    fn man(l: &Lab, folder: &str) -> manifest::GameManifest {
        read_manifest(&l.root.join("common").join(folder))
            .unwrap()
            .unwrap()
    }

    const OTOMI_SEARCH: &str = "https://otomi-games.com/?s=";
    const RYUU_SEARCH: &str = "https://www.ryuugames.com/?s=";
    const KIMOCHI_SEARCH: &str = "https://kimochi.info/?s=";
    const OTOMI_PAGE: &str = "https://otomi-games.com/monster-girl-town/";

    fn town_fake() -> Fake {
        Fake::new(vec![
            (OTOMI_SEARCH, Ok(fixture("otomi/search_results.html"))),
            (OTOMI_PAGE, Ok(fixture("otomi/game.html"))),
            (RYUU_SEARCH, Ok(fixture("ryuu/search_empty.html"))),
            (KIMOCHI_SEARCH, Ok(fixture("kimochi/search_empty.html"))),
        ])
    }

    #[test]
    fn sure_match_is_linked_with_media() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let out = process_game(&l.state, &f, gid(&l, "Monster Girl Town")).unwrap();
        assert_eq!(
            out,
            Outcome::Linked {
                site: "otomi".into()
            }
        );
        let m = man(&l, "Monster Girl Town");
        assert_eq!(m.meta_status.unwrap().state, State::Linked);
        assert_eq!(m.sources[0].site, "otomi");
        assert!(m.description.is_some());
        let cover = m.media.unwrap().cover.unwrap();
        assert!(
            l.root
                .join("common")
                .join("Monster Girl Town")
                .join("_media")
                .join(cover)
                .is_file()
        );
    }

    #[test]
    fn ambiguous_gives_needs_choice_and_candidates_file() {
        let l = lab(&["Monster Girl Conquest Records Battle"]);
        let f = town_fake();
        let out = process_game(
            &l.state,
            &f,
            gid(&l, "Monster Girl Conquest Records Battle"),
        )
        .unwrap();
        let Outcome::NeedsChoice { candidates } = out else {
            panic!("{out:?}");
        };
        assert!((1..=MAX_STORED_CANDIDATES).contains(&candidates));
        let m = man(&l, "Monster Girl Conquest Records Battle");
        assert_eq!(m.meta_status.unwrap().state, State::NeedsChoice);
        assert!(m.sources.is_empty());
        let p = cache_dir(&l.root)
            .join("candidates")
            .join("Monster Girl Conquest Records Battle.json");
        assert!(p.is_file());
        let text = fs::read_to_string(p).unwrap();
        assert!(!text.contains("<html"));
        let info = status(&l.state, gid(&l, "Monster Girl Conquest Records Battle")).unwrap();
        assert_eq!(info.candidates.len(), candidates);
        assert_eq!(f.count(OTOMI_PAGE), 0);
    }

    #[test]
    fn nothing_found_is_not_found() {
        let l = lab(&["Zzyzx Quux"]);
        let f = Fake::new(vec![
            (OTOMI_SEARCH, Ok(fixture("otomi/search_empty.html"))),
            (RYUU_SEARCH, Ok(fixture("ryuu/search_empty.html"))),
            (KIMOCHI_SEARCH, Ok(fixture("kimochi/search_empty.html"))),
        ]);
        let out = process_game(&l.state, &f, gid(&l, "Zzyzx Quux")).unwrap();
        assert_eq!(out, Outcome::NotFound);
        assert_eq!(
            man(&l, "Zzyzx Quux").meta_status.unwrap().state,
            State::NotFound
        );
    }

    #[test]
    fn blocked_site_does_not_stop_others() {
        let l = lab(&["Monster Girl Town"]);
        let mut f = town_fake();
        f.routes
            .insert(0, (RYUU_SEARCH.into(), Err(ScrapeError::Blocked)));
        f.routes
            .insert(0, (KIMOCHI_SEARCH.into(), Err(ScrapeError::Blocked)));
        let out = process_game(&l.state, &f, gid(&l, "Monster Girl Town")).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
    }

    #[test]
    fn all_sites_failing_is_error_status() {
        let l = lab(&["Monster Girl Town"]);
        let f = Fake::new(vec![
            (OTOMI_SEARCH, Err(ScrapeError::Blocked)),
            (RYUU_SEARCH, Err(ScrapeError::Network("x".into()))),
            (KIMOCHI_SEARCH, Err(ScrapeError::Blocked)),
        ]);
        let out = process_game(&l.state, &f, gid(&l, "Monster Girl Town")).unwrap();
        assert!(matches!(out, Outcome::Error(_)));
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert_eq!(st.state, State::Error);
        assert!(st.message.is_some());
    }

    #[test]
    fn read_only_library_is_refused() {
        let first = lab(&["Monster Girl Town"]);
        let second = Library::open(&first.root, "pc-b").unwrap();
        assert!(second.read_only());
        let st = AppState::new(first.root.join("cfg2"), Some(second), None);
        let f = town_fake();
        let id = lock(&st)
            .unwrap()
            .as_ref()
            .unwrap()
            .game_id_by_folder("Monster Girl Town")
            .unwrap()
            .unwrap();
        assert_eq!(process_game(&st, &f, id), Err(ScrapeError::ReadOnly));
        assert!(f.calls.lock().unwrap().is_empty());
        assert!(unlink(&st, id, "otomi").is_err());
        assert!(set_field(&st, id, "tags", &serde_json::json!(["x"])).is_err());
        assert_eq!(scan_all(&st), Err(ScrapeError::ReadOnly));
        let r = link_url(&st, &f, id, OTOMI_PAGE).unwrap_err();
        assert!(r.starts_with(READ_ONLY_CODE), "{r}");
        assert!(man(&first, "Monster Girl Town").sources.is_empty());
    }

    #[test]
    fn link_with_foreign_url_is_refused() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        let e = link_url(&l.state, &f, id, "https://evil.example/monster-girl-town/").unwrap_err();
        assert!(e.starts_with(URL_UNKNOWN_CODE), "{e}");
        assert!(f.calls.lock().unwrap().is_empty());
        let ok = link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        assert!(ok.cover_saved || ok.images_failed == 0);
        assert_eq!(man(&l, "Monster Girl Town").sources.len(), 1);
    }

    #[test]
    fn refresh_keeps_user_edited_fields() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        set_field(
            &l.state,
            id,
            "description",
            &serde_json::json!("Mijn tekst"),
        )
        .unwrap();
        assert_eq!(man(&l, "Monster Girl Town").user_edited, ["description"]);
        let out = process_game(&l.state, &f, id).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }));
        let m = man(&l, "Monster Girl Town");
        assert_eq!(m.description.as_deref(), Some("Mijn tekst"));
        // Restore: the next refresh fills the field again.
        reset_field(&l.state, id, "description").unwrap();
        assert!(man(&l, "Monster Girl Town").user_edited.is_empty());
        process_game(&l.state, &f, id).unwrap();
        assert_ne!(
            man(&l, "Monster Girl Town").description.as_deref(),
            Some("Mijn tekst")
        );
    }

    #[test]
    fn set_field_validates_and_unlink_works() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        assert!(set_field(&l.state, id, "title", &serde_json::json!("x")).is_err());
        assert!(set_field(&l.state, id, "tags", &serde_json::json!("x")).is_err());
        set_field(&l.state, id, "tags", &serde_json::json!([" a ", "A", "b"])).unwrap();
        set_field(&l.state, id, "developer", &serde_json::json!("")).unwrap();
        let m = man(&l, "Monster Girl Town");
        assert_eq!(m.tags, ["a", "b"]);
        assert_eq!(m.developer, None);
        assert_eq!(m.user_edited, ["tags", "developer"]);
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        unlink(&l.state, id, "otomi").unwrap();
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.is_empty());
        assert_eq!(m.meta_status.unwrap().state, State::NotFound);
        assert_eq!(m.tags, ["a", "b"]);
    }

    /// Otomi page whose title names a completely different game.
    fn other_title_page() -> String {
        fixture("otomi/game.html").replace("Monster Girl Town", "Totally Different Quest")
    }

    // --- I1: a game unlinked by the user is never automatically linked again ---

    #[test]
    fn unlinked_game_is_never_auto_linked_but_keeps_candidates() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        unlink(&l.state, id, "otomi").unwrap();
        let before = f.count(OTOMI_PAGE);
        let out = process_game(&l.state, &f, id).unwrap();
        assert!(matches!(out, Outcome::NeedsChoice { .. }), "{out:?}");
        assert_eq!(f.count(OTOMI_PAGE), before, "pagina niet opgehaald");
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.is_empty());
        let st = m.meta_status.unwrap();
        assert_eq!(st.state, State::NeedsChoice);
        assert!(st.unlinked, "markering blijft staan");
        assert!(!status(&l.state, id).unwrap().candidates.is_empty());
        // The marker also keeps `scan_all` out.
        assert_eq!(scan_all(&l.state), Ok(0));
    }

    // --- I2: unlinking and clearing ---

    #[test]
    fn unlinking_last_source_clears_latest_version_and_update_badge() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        let dir = l.root.join("common").join("Monster Girl Town");
        edit_manifest_with(&dir, |m| {
            m.sources[0].version = Some("9.9".into());
            apply::recompute_latest(m);
            m.versions[0].version = Some("1.0".into());
        })
        .unwrap();
        let b = briefs(&l.state, &[id, 987_654]);
        assert_eq!(b.len(), 1, "onbekende game wordt weggelaten");
        assert_eq!(b[0].game_id, id);
        let info = status(&l.state, id).unwrap();
        assert_eq!(info.latest_version.as_deref(), Some("9.9"));
        assert_eq!(info.latest_version_site.as_deref(), Some("otomi"));
        assert!(info.update_available);
        unlink(&l.state, id, "otomi").unwrap();
        let info = status(&l.state, id).unwrap();
        assert_eq!(info.latest_version, None);
        assert_eq!(info.latest_version_site, None);
        assert!(!info.update_available);
        assert_eq!(man(&l, "Monster Girl Town").latest_version, None);
    }

    #[test]
    fn unlinking_the_supplying_site_falls_back_to_the_other_one() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let dir = l.root.join("common").join("Monster Girl Town");
        let link = |site: &str, v: &str| SourceLink {
            site: site.into(),
            url: format!("https://{site}.test/x"),
            fetched_at: Some(1),
            version: Some(v.into()),
            baseline_version: None,
        };
        edit_manifest_with(&dir, |m| {
            m.sources = vec![link("ryuu", "5.0"), link("otomi", "2.0")];
            apply::recompute_latest(m);
        })
        .unwrap();
        assert_eq!(
            status(&l.state, id).unwrap().latest_version_site.as_deref(),
            Some("otomi")
        );
        unlink(&l.state, id, "otomi").unwrap();
        let info = status(&l.state, id).unwrap();
        assert_eq!(info.latest_version.as_deref(), Some("5.0"));
        assert_eq!(info.latest_version_site.as_deref(), Some("ryuu"));
    }

    #[test]
    fn clear_metadata_removes_own_media_and_unedited_fields() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        set_field(&l.state, id, "tags", &serde_json::json!(["mijn"])).unwrap();
        let dir = l.root.join("common").join("Monster Girl Town");
        let media_dir = dir.join("_media");
        let own: Vec<String> = {
            let md = man(&l, "Monster Girl Town").media.unwrap();
            md.cover.into_iter().chain(md.screenshots).collect()
        };
        assert!(!own.is_empty());
        fs::write(media_dir.join("vreemd.png"), b"x").unwrap();
        edit_manifest_with(&dir, |m| {
            m.sources[0].version = Some("9.9".into());
            apply::recompute_latest(m);
        })
        .unwrap();
        clear_metadata(&l.state, id).unwrap();
        let m = man(&l, "Monster Girl Town");
        assert_eq!(m.description, None);
        assert_eq!(m.developer, None);
        assert_eq!(m.tags, ["mijn"], "bewerkte velden blijven");
        assert!(m.sources.is_empty());
        assert_eq!(m.latest_version, None);
        assert_eq!(m.media, None);
        let st = m.meta_status.unwrap();
        assert!(st.unlinked && st.state == State::NotFound);
        for n in &own {
            assert!(!media_dir.join(n).exists(), "{n} hoort weg");
        }
        assert!(
            media_dir.join("vreemd.png").exists(),
            "vreemd bestand blijft"
        );
        let games = lock(&l.state).unwrap().as_ref().unwrap().games().unwrap();
        assert_eq!(games[0].cover, None);
        assert_eq!(scan_all(&l.state), Ok(0));
        assert!(!status(&l.state, id).unwrap().update_available);
    }

    #[test]
    fn clear_metadata_is_refused_when_read_only() {
        let first = lab(&["Monster Girl Town"]);
        let second = Library::open(&first.root, "pc-b").unwrap();
        let st = AppState::new(first.root.join("cfg2"), Some(second), None);
        let id = lock(&st)
            .unwrap()
            .as_ref()
            .unwrap()
            .game_id_by_folder("Monster Girl Town")
            .unwrap()
            .unwrap();
        assert_eq!(clear_metadata(&st, id), Err(ScrapeError::ReadOnly));
    }

    // --- I3: no full re-download on refresh ---

    #[test]
    fn refresh_does_not_download_unchanged_images_again() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        let first = man(&l, "Monster Girl Town").media.unwrap();
        assert!(first.cover_url.is_some());
        let n = f.byte_calls.lock().unwrap().len();
        assert!(n > 0);
        process_game(&l.state, &f, id).unwrap();
        assert_eq!(
            f.byte_calls.lock().unwrap().len(),
            n,
            "geen nieuwe downloads"
        );
        assert_eq!(man(&l, "Monster Girl Town").media.unwrap(), first);
        // If a file is missing, it is fetched again.
        let dir = l
            .root
            .join("common")
            .join("Monster Girl Town")
            .join("_media");
        fs::remove_file(dir.join(first.cover.as_ref().unwrap())).unwrap();
        process_game(&l.state, &f, id).unwrap();
        assert!(f.byte_calls.lock().unwrap().len() > n);
        let again = man(&l, "Monster Girl Town").media.unwrap();
        assert!(dir.join(again.cover.unwrap()).is_file());
    }

    #[test]
    fn refresh_with_several_sources_takes_media_only_from_the_preferred_one() {
        let l = lab(&["Monster Girl Town"]);
        let ryuu_page = "https://www.ryuugames.com/eng-monster-girl-survivor-uncensored/";
        let ryuu_html =
            fixture("ryuu/game.html").replace("Monster Girl Survivor", "Monster Girl Town");
        let mut f = town_fake();
        f.routes.insert(0, (ryuu_page.into(), Ok(ryuu_html)));
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        link_url(&l.state, &f, id, ryuu_page).unwrap();
        assert_eq!(man(&l, "Monster Girl Town").sources.len(), 2);
        f.byte_calls.lock().unwrap().clear();
        // Both sites are "changed" compared to what is in the manifest.
        let dir = l.root.join("common").join("Monster Girl Town");
        edit_manifest_with(&dir, |m| {
            if let Some(md) = m.media.as_mut() {
                md.cover_url = None;
                md.screenshot_urls.clear();
            }
        })
        .unwrap();
        process_game(&l.state, &f, id).unwrap();
        let bytes = f.byte_calls.lock().unwrap().clone();
        assert!(!bytes.is_empty(), "de voorkeurssite haalt wel afbeeldingen");
        let ryuu_hosts = ["ryuugames.com", "steamstatic.com"];
        assert!(
            bytes
                .iter()
                .all(|u| !ryuu_hosts.iter().any(|h| u.contains(h))),
            "geen afbeeldingen van de andere site: {bytes:?}"
        );
    }

    #[test]
    fn user_refresh_bypasses_the_page_cache_but_automatic_runs_do_not() {
        let l = lab(&["Monster Girl Town"]);
        let f = Arc::new(town_fake());
        l.state.meta.set_fetcher(&l.root, f.clone());
        struct Quiet;
        impl MetaUi for Quiet {
            fn changed(&self, _: i64) {}
            fn progress(&self, _: usize, _: usize) {}
        }
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, f.as_ref(), id, OTOMI_PAGE).unwrap();
        f.fresh_calls.lock().unwrap().clear();
        l.state.meta.enqueue(&l.root, &[id]);
        assert!(run_next(&l.state, &Quiet));
        assert!(
            f.fresh_calls.lock().unwrap().is_empty(),
            "automatisch: cache mag"
        );
        l.state.meta.enqueue_fresh(&l.root, id);
        assert!(run_next(&l.state, &Quiet));
        assert_eq!(f.fresh_calls.lock().unwrap().len(), 1);
        // The marker only applies to one run.
        l.state.meta.enqueue(&l.root, &[id]);
        assert!(run_next(&l.state, &Quiet));
        assert_eq!(f.fresh_calls.lock().unwrap().len(), 1);
    }

    // --- I4: check on the fetched page for automatic paths ---

    #[test]
    fn auto_link_refuses_a_page_with_another_title() {
        let l = lab(&["Monster Girl Town"]);
        let mut f = town_fake();
        f.routes
            .insert(0, (OTOMI_PAGE.into(), Ok(other_title_page())));
        let id = gid(&l, "Monster Girl Town");
        let out = process_game(&l.state, &f, id).unwrap();
        assert!(matches!(out, Outcome::NeedsChoice { .. }), "{out:?}");
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.is_empty());
        assert_eq!(m.description, None);
        assert_eq!(m.media, None);
        assert!(f.byte_calls.lock().unwrap().is_empty(), "niets gedownload");
        assert_eq!(m.meta_status.unwrap().state, State::NeedsChoice);
    }

    // --- N1, N2 ---

    #[test]
    fn refresh_of_a_hand_linked_game_with_a_different_title_still_works() {
        let l = lab(&["Heel Andere Naam"]);
        let f = town_fake();
        let id = gid(&l, "Heel Andere Naam");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        let out = process_game(&l.state, &f, id).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
        assert_eq!(
            man(&l, "Heel Andere Naam").meta_status.unwrap().state,
            State::Linked
        );
    }

    #[test]
    fn clear_removes_queued_jobs_and_blocks_a_running_auto_commit() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        l.state.meta.enqueue(&l.root, &[id]);
        clear_metadata(&l.state, id).unwrap();
        assert!(!l.state.meta.is_queued(id));
        // An automatic apply (worker) after clearing records nothing and leaves no files behind.
        let src = all_sources()
            .into_iter()
            .find(|s| s.id() == "otomi")
            .unwrap();
        let dir = l.root.join("common").join("Monster Girl Town");
        let opts = PageOpts {
            fresh: false,
            media: true,
            guard: None,
            auto: true,
        };
        assert!(apply_page(&l.state, &f, src.as_ref(), OTOMI_PAGE, &dir, opts).is_err());
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.is_empty() && m.media.is_none() && m.description.is_none());
        let leftovers = fs::read_dir(dir.join("_media"))
            .map(|r| r.count())
            .unwrap_or(0);
        assert_eq!(leftovers, 0);
        // Manual linking is allowed.
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        assert_eq!(man(&l, "Monster Girl Town").sources.len(), 1);
    }

    // --- M1, M4, M6 ---

    #[test]
    fn search_stops_a_failing_site_after_its_first_error() {
        let l = lab(&["Monster Girl Conquest Records Battle"]);
        let title = "Monster Girl Conquest Records Battle";
        assert!(queries_for(title).len() > 1);
        let f = Fake::new(vec![
            (OTOMI_SEARCH, Err(ScrapeError::Network("time-out".into()))),
            (RYUU_SEARCH, Ok(fixture("ryuu/search_empty.html"))),
            (KIMOCHI_SEARCH, Ok(fixture("kimochi/search_empty.html"))),
        ]);
        let out = process_game(&l.state, &f, gid(&l, title)).unwrap();
        assert_eq!(
            f.count(OTOMI_SEARCH),
            1,
            "een fout: geen vervolgzoekopdrachten"
        );
        let Outcome::Error(msg) = out else {
            panic!("{out:?}");
        };
        assert!(msg.starts_with("Otomi Games: "), "{msg}");
        assert!(!msg.contains("otomi:"));
    }

    #[test]
    fn manual_search_reports_failing_sites() {
        let l = lab(&["Monster Girl Town"]);
        let mut f = town_fake();
        f.routes
            .insert(0, (RYUU_SEARCH.into(), Err(ScrapeError::Blocked)));
        let r = search(&l.state, &f, gid(&l, "Monster Girl Town"), None).unwrap();
        assert!(!r.candidates.is_empty());
        assert_eq!(r.errors.len(), 1);
        assert_eq!(r.errors[0].site, "ryuu");
        assert!(r.errors[0].message.starts_with(BLOCKED_CODE));
        let json = serde_json::to_value(&r).unwrap();
        assert!(json["errors"][0]["site"].is_string());
    }

    // --- M2, M3 ---

    #[test]
    fn stop_scan_empties_the_queue() {
        let l = lab(&["Alpha Game", "Beta Game"]);
        assert_eq!(scan_all(&l.state), Ok(2));
        stop_scan(&l.state);
        assert!(l.state.meta.queued().is_empty());
        assert!(!l.state.meta.is_queued(gid(&l, "Alpha Game")));
    }

    #[test]
    fn creating_the_fetcher_prunes_old_cache_files() {
        let l = lab(&["Alpha Game"]);
        let dir = cache_dir(&l.root);
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("oud.html");
        let new = dir.join("nieuw.html");
        fs::write(&old, "x").unwrap();
        fs::write(&new, "x").unwrap();
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(40 * 24 * 3600))
            .unwrap();
        l.state.meta.fetcher_for(&l.root).unwrap();
        assert!(!old.exists());
        assert!(new.exists());
    }

    #[test]
    fn worker_never_holds_library_lock_while_fetching() {
        let l = lab(&["Monster Girl Town"]);
        let f = Arc::new(town_fake());
        *f.probe.lock().unwrap() = Some(l.state.clone());
        l.state.meta.set_fetcher(&l.root, f.clone());
        struct Rec(Mutex<Vec<(usize, usize)>>, Mutex<Vec<i64>>);
        impl MetaUi for Rec {
            fn changed(&self, id: i64) {
                self.1.lock().unwrap().push(id);
            }
            fn progress(&self, d: usize, t: usize) {
                self.0.lock().unwrap().push((d, t));
            }
        }
        let ui = Rec(Mutex::new(vec![]), Mutex::new(vec![]));
        let id = gid(&l, "Monster Girl Town");
        assert_eq!(l.state.meta.enqueue(&l.root, &[id, id]), 1);
        assert!(run_next(&l.state, &ui));
        assert!(!run_next(&l.state, &ui));
        assert!(f.calls.lock().unwrap().len() >= 3);
        assert!(f.lock_free.lock().unwrap().iter().all(|ok| *ok));
        assert_eq!(*ui.1.lock().unwrap(), [id]);
        assert_eq!(*ui.0.lock().unwrap(), [(1, 1)]);
        assert_eq!(
            man(&l, "Monster Girl Town").meta_status.unwrap().state,
            State::Linked
        );
    }

    #[test]
    fn scan_all_queues_only_unlinked_games() {
        let l = lab(&["Monster Girl Town", "Other Game"]);
        let f = town_fake();
        link_url(&l.state, &f, gid(&l, "Monster Girl Town"), OTOMI_PAGE).unwrap();
        assert_eq!(scan_all(&l.state), Ok(1));
        assert!(l.state.meta.is_queued(gid(&l, "Other Game")));
        assert_eq!(scan_all(&l.state), Ok(0));
    }

    #[test]
    fn unlikely_only_is_not_found_but_keeps_candidates() {
        let l = lab(&["Monster Girl Town 7"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town 7");
        let out = process_game(&l.state, &f, id).unwrap();
        let p = cache_dir(&l.root)
            .join("candidates")
            .join("Monster Girl Town 7.json");
        match out {
            Outcome::NotFound => {
                assert!(p.is_file(), "kandidaten blijven bewaard");
                let info = status(&l.state, id).unwrap();
                assert_eq!(info.state, Some(State::NotFound));
                assert!(!info.candidates.is_empty());
                assert!(info.candidates.iter().all(|c| c.confidence == "unlikely"));
            }
            other => panic!("verwacht NotFound, kreeg {other:?}"),
        }
    }

    #[test]
    fn unlink_marker_blocks_scan_all_until_relinked() {
        let l = lab(&["Monster Girl Town"]);
        let f = town_fake();
        let id = gid(&l, "Monster Girl Town");
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        unlink(&l.state, id, "otomi").unwrap();
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert!(st.unlinked && st.state == State::NotFound);
        assert!(status(&l.state, id).unwrap().unlinked);
        assert_eq!(scan_all(&l.state), Ok(0));
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert!(!st.unlinked && st.state == State::Linked);
    }

    #[test]
    fn scan_all_skips_recent_not_found_but_not_old_ones() {
        let l = lab(&["Alpha Game", "Beta Game"]);
        let dir = l.root.join("common").join("Alpha Game");
        let at = now();
        edit_manifest_with(&dir, |m| {
            m.meta_status = Some(MetaStatus {
                state: State::NotFound,
                checked_at: at - 3600,
                message: None,
                unlinked: false,
                unlinked_sites: Vec::new(),
                enrich_message: None,
            });
        })
        .unwrap();
        let dir = l.root.join("common").join("Beta Game");
        edit_manifest_with(&dir, |m| {
            m.meta_status = Some(MetaStatus {
                state: State::NeedsChoice,
                checked_at: at - 8 * 24 * 3600,
                message: None,
                unlinked: false,
                unlinked_sites: Vec::new(),
                enrich_message: None,
            });
        })
        .unwrap();
        assert_eq!(scan_all(&l.state), Ok(1));
        assert!(l.state.meta.is_queued(gid(&l, "Beta Game")));
    }

    #[test]
    fn jobs_of_another_library_are_skipped() {
        let l = lab(&["Monster Girl Town"]);
        let f = Arc::new(town_fake());
        l.state.meta.set_fetcher(&l.root, f.clone());
        struct Rec(Mutex<Vec<i64>>);
        impl MetaUi for Rec {
            fn changed(&self, id: i64) {
                self.0.lock().unwrap().push(id);
            }
            fn progress(&self, _: usize, _: usize) {}
        }
        let ui = Rec(Mutex::new(vec![]));
        let id = gid(&l, "Monster Girl Town");
        l.state.meta.enqueue(Path::new("X:\\andere bieb"), &[id]);
        assert!(run_next(&l.state, &ui));
        assert!(f.calls.lock().unwrap().is_empty());
        assert!(ui.0.lock().unwrap().is_empty());
        assert!(man(&l, "Monster Girl Town").meta_status.is_none());
        // A new job for the current library makes old ones from another library lapse.
        l.state.meta.enqueue(Path::new("X:\\andere bieb"), &[id]);
        l.state.meta.enqueue(&l.root, &[id]);
        assert_eq!(l.state.meta.queued(), [id]);
        l.state.meta.clear();
        assert!(l.state.meta.queued().is_empty());
    }

    #[test]
    fn link_requires_https_and_same_site_after_redirect() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = town_fake();
        let e = link_url(
            &l.state,
            &f,
            id,
            "http://otomi-games.com/monster-girl-town/",
        )
        .unwrap_err();
        assert!(e.starts_with(URL_UNKNOWN_CODE), "{e}");
        assert!(f.calls.lock().unwrap().is_empty());
        let mut f = town_fake();
        f.final_url = Some("https://evil.example/monster-girl-town/".into());
        assert!(link_url(&l.state, &f, id, OTOMI_PAGE).is_err());
        assert!(man(&l, "Monster Girl Town").sources.is_empty());
        assert!(
            !l.root
                .join("common")
                .join("Monster Girl Town")
                .join("_media")
                .exists()
        );
    }

    #[test]
    fn set_field_does_not_wait_for_a_slow_download() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let mut f = town_fake();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        f.gate = Some(gate.clone());
        let entered = f.entered.clone();
        let f = Arc::new(f);
        let (st, ff) = (l.state.clone(), f.clone());
        let h = std::thread::spawn(move || link_url(&st, ff.as_ref(), id, OTOMI_PAGE));
        let start = std::time::Instant::now();
        while !entered.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        // The download hangs; a manual edit must still succeed immediately.
        set_field(&l.state, id, "developer", &serde_json::json!("Ik")).unwrap();
        assert!(l.state.library.try_lock().is_ok());
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        h.join().unwrap().unwrap();
        let m = man(&l, "Monster Girl Town");
        assert_eq!(m.developer.as_deref(), Some("Ik"));
        assert_eq!(m.sources.len(), 1);
    }

    #[test]
    fn concurrent_applies_and_edits_do_not_lose_updates() {
        let l = lab(&["Monster Girl Town"]);
        let f = Arc::new(town_fake());
        let id = gid(&l, "Monster Girl Town");
        let mut hs = Vec::new();
        for i in 0..4 {
            let (st, f) = (l.state.clone(), f.clone());
            hs.push(std::thread::spawn(move || {
                if i % 2 == 0 {
                    link_url(&st, f.as_ref(), id, OTOMI_PAGE).unwrap();
                } else {
                    set_field(&st, id, "developer", &serde_json::json!("Ik")).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let m = man(&l, "Monster Girl Town");
        assert_eq!(m.developer.as_deref(), Some("Ik"));
        assert!(m.user_edited.contains(&"developer".to_string()));
        assert_eq!(m.sources.len(), 1);
        let n = fs::read_dir(
            l.root
                .join("common")
                .join("Monster Girl Town")
                .join("_media"),
        )
        .unwrap()
        .count();
        let md = m.media.unwrap();
        assert_eq!(n, md.cover.iter().count() + md.screenshots.len());
    }

    // --- F95Zone ---

    /// Fake backend for the F95 window: answers per URL prefix with a fixture.
    struct F95Fake {
        calls: Mutex<Vec<String>>,
    }

    impl crate::scrape::webview_fetch::PageBackend for F95Fake {
        fn fetch(
            &self,
            url: &str,
            _: usize,
            _: bool,
        ) -> Result<crate::scrape::webview_fetch::RawResponse, ScrapeError> {
            self.calls.lock().unwrap().push(url.to_string());
            let body = if url.contains("latest_data.php") {
                fixture("f95zone/latest.json")
            } else if url.contains("/threads/223966/") {
                fixture("f95zone/thread.html")
            } else {
                return Err(ScrapeError::NotFound);
            };
            Ok(crate::scrape::webview_fetch::RawResponse {
                status: 200,
                url: url.to_string(),
                content_type: "text/html".into(),
                body: body.into_bytes(),
            })
        }
    }

    fn f95_router(f95: Arc<F95Fake>) -> (F95Router, Arc<Fake>) {
        let http = Arc::new(Fake::new(vec![
            (OTOMI_SEARCH, Ok(fixture("otomi/search_empty.html"))),
            (RYUU_SEARCH, Ok(fixture("ryuu/search_empty.html"))),
            (KIMOCHI_SEARCH, Ok(fixture("kimochi/search_empty.html"))),
            (OTOMI_PAGE, Ok(fixture("otomi/game.html"))),
        ]));
        let wv: Arc<dyn Fetcher> =
            Arc::new(crate::scrape::webview_fetch::WebviewFetcher::with_parts(
                f95,
                Arc::new(crate::scrape::fetch::SystemClock::new()),
            ));
        let slot: Arc<Mutex<Option<Arc<dyn Fetcher>>>> = Arc::new(Mutex::new(Some(wv)));
        (F95Router::new(http.clone(), slot), http)
    }

    fn enable_f95(l: &Lab, on: bool) {
        crate::settings::save(
            &l.state.settings_dir,
            &crate::settings::Settings {
                f95_enabled: on,
                ..Default::default()
            },
        )
        .unwrap();
    }

    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }

    #[test]
    fn f95_is_only_searched_when_enabled() {
        let l = lab(&["Tame It Too!"]);
        let f95 = Arc::new(F95Fake {
            calls: Mutex::new(Vec::new()),
        });
        let (router, _) = f95_router(f95.clone());
        let id = gid(&l, "Tame It Too!");
        let out = process_game(&l.state, &router, id).unwrap();
        assert_eq!(out, Outcome::NotFound, "F95 staat uit");
        assert!(f95.calls.lock().unwrap().is_empty());
        enable_f95(&l, true);
        let out = process_game(&l.state, &router, id).unwrap();
        assert!(!f95.calls.lock().unwrap().is_empty());
        assert!(
            matches!(out, Outcome::Linked { .. } | Outcome::NeedsChoice { .. }),
            "{out:?}"
        );
    }

    #[test]
    fn f95_page_is_parsed_in_memory_and_nothing_raw_is_cached() {
        let l = lab(&["Tame It Too!"]);
        enable_f95(&l, true);
        let f95 = Arc::new(F95Fake {
            calls: Mutex::new(Vec::new()),
        });
        let (router, _) = f95_router(f95.clone());
        let id = gid(&l, "Tame It Too!");
        // Link directly to the thread: the page goes through the F95 window.
        let rep = link_url(&l.state, &router, id, "https://f95zone.to/threads/223966/");
        assert!(rep.is_ok(), "{rep:?}");
        let m = man(&l, "Tame It Too!");
        assert_eq!(m.sources[0].site, "f95");
        assert!(
            m.description
                .as_deref()
                .is_some_and(|d| d.starts_with("Tame It Too!"))
        );
        // A search round (JSON) also goes through memory only.
        let _ = search(&l.state, &router, id, None).unwrap();
        assert!(
            f95.calls
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("latest_data.php"))
        );
        // Nothing from F95 (raw HTML or JSON) is in the cache; only candidate data may be.
        let mut files = Vec::new();
        walk(&l.root.join(".launcher"), &mut files);
        for p in files {
            let name = p.to_string_lossy().to_lowercase();
            assert!(!name.ends_with(".html"), "{name}");
            let Ok(text) = fs::read_to_string(&p) else {
                continue;
            };
            for needle in [
                "<html",
                "bbWrapper",
                "\"thread_id\"",
                "\"msg\"",
                "data-user-id",
                "_xfToken",
            ] {
                assert!(!text.contains(needle), "{name} bevat {needle}");
            }
        }
        // And the manifest contains no account data.
        let json = fs::read_to_string(l.root.join("common").join("Tame It Too!").join("game.json"))
            .unwrap();
        for needle in ["visitor", "data-user-id", "_xfToken", "Asmodeev"] {
            assert!(!json.contains(needle), "game.json bevat {needle}");
        }
    }

    #[test]
    fn disabled_f95_creates_no_window_and_keeps_links() {
        let l = lab(&["Tame It Too!"]);
        let f95 = Arc::new(F95Fake {
            calls: Mutex::new(Vec::new()),
        });
        let (router, _) = f95_router(f95.clone());
        let id = gid(&l, "Tame It Too!");
        // Off: an F95 link is refused, without a single request.
        let err =
            link_url(&l.state, &router, id, "https://f95zone.to/threads/223966/").unwrap_err();
        assert!(err.starts_with(F95_DISABLED_CODE), "{err}");
        assert!(f95.calls.lock().unwrap().is_empty());
        // On: linking succeeds.
        enable_f95(&l, true);
        link_url(&l.state, &router, id, "https://f95zone.to/threads/223966/").unwrap();
        let before = man(&l, "Tame It Too!");
        let n = f95.calls.lock().unwrap().len();
        assert!(n > 0);
        // Off again: refresh skips F95; link and status stay, no requests.
        enable_f95(&l, false);
        let out = process_game(&l.state, &router, id).unwrap();
        assert_eq!(out, Outcome::Linked { site: "f95".into() });
        assert_eq!(f95.calls.lock().unwrap().len(), n);
        let after = man(&l, "Tame It Too!");
        assert_eq!(after.sources, before.sources);
        assert_eq!(after.meta_status, before.meta_status);
        let _ = search(&l.state, &router, id, None);
        assert_eq!(f95.calls.lock().unwrap().len(), n);
    }

    #[test]
    fn f95_login_required_is_reported_not_fatal() {
        let l = lab(&["Monster Girl Town"]);
        enable_f95(&l, true);
        let mut f = town_fake();
        f.routes.insert(
            0,
            (
                "https://f95zone.to/".into(),
                Err(ScrapeError::LoginRequired),
            ),
        );
        let out = process_game(&l.state, &f, gid(&l, "Monster Girl Town")).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
        assert!(code_msg(&ScrapeError::LoginRequired).starts_with(LOGIN_REQUIRED_CODE));
    }

    #[test]
    fn f95_login_required_is_silent() {
        let l = lab(&["Zzyzx Quux"]);
        enable_f95(&l, true);
        let id = gid(&l, "Zzyzx Quux");
        let dir = l.root.join("common").join("Zzyzx Quux");
        // An old error message of this kind disappears in the next round.
        edit_manifest_with(&dir, |m| {
            m.meta_status = Some(MetaStatus {
                state: State::Error,
                checked_at: 1,
                message: Some("F95Zone: Log in to F95Zone in Settings".into()),
                unlinked: false,
                unlinked_sites: Vec::new(),
                enrich_message: None,
            });
        })
        .unwrap();
        let f = Fake::new(vec![
            ("https://f95zone.to/", Err(ScrapeError::LoginRequired)),
            (OTOMI_SEARCH, Ok(fixture("otomi/search_empty.html"))),
            (RYUU_SEARCH, Ok(fixture("ryuu/search_empty.html"))),
            (KIMOCHI_SEARCH, Ok(fixture("kimochi/search_empty.html"))),
        ]);
        let out = process_game(&l.state, &f, id).unwrap();
        assert_eq!(out, Outcome::NotFound);
        let st = man(&l, "Zzyzx Quux").meta_status.unwrap();
        assert_eq!(st.state, State::NotFound);
        assert!(st.message.is_none());
        // A real error from another source stays an error.
        let f = Fake::new(vec![
            ("https://f95zone.to/", Err(ScrapeError::LoginRequired)),
            (OTOMI_SEARCH, Err(ScrapeError::Network("kapot".into()))),
            (RYUU_SEARCH, Ok(fixture("ryuu/search_empty.html"))),
            (KIMOCHI_SEARCH, Ok(fixture("kimochi/search_empty.html"))),
        ]);
        let Outcome::Error(msg) = process_game(&l.state, &f, id).unwrap() else {
            panic!("fout verwacht");
        };
        assert!(!msg.contains("F95"), "{msg}");
    }

    #[test]
    fn rj_folder_gets_source_title_and_index_follows() {
        let name = "[Kimochi] RJ01386981";
        let l = lab(&[name]);
        let id = gid(&l, name);
        let f = town_fake();
        link_url(&l.state, &f, id, OTOMI_PAGE).unwrap();
        let m = man(&l, name);
        assert_eq!(m.title, "Monster Girl Town");
        assert_eq!(
            m.field_sources.get("title").map(String::as_str),
            Some("otomi")
        );
        let games = lock(&l.state).unwrap().as_ref().unwrap().games().unwrap();
        assert_eq!(games[0].title, "Monster Girl Town");
        // Unlinking puts the placeholder back, also in the index.
        unlink(&l.state, id, "otomi").unwrap();
        assert_eq!(man(&l, name).title, "RJ01386981");
        let games = lock(&l.state).unwrap().as_ref().unwrap().games().unwrap();
        assert_eq!(games[0].title, "RJ01386981");
    }

    // --- phase 6: F95 first, F95 side search and backfill ---

    #[test]
    fn preference_order() {
        let order = [
            "f95", "kimochi", "otomi", "ryuu", "dlsite", "vndb", "egs", "fanza", "bangumi",
        ];
        for w in order.windows(2) {
            assert!(preference(w[0]) < preference(w[1]), "{} < {}", w[0], w[1]);
        }
        assert!(preference("bangumi") < preference("onbekend"));
    }

    #[test]
    fn recompute_latest_prefers_kimochi_over_otomi() {
        let l = lab(&["Monster Girl Town"]);
        let mut m = man(&l, "Monster Girl Town");
        let link = |site: &str, v: &str| SourceLink {
            site: site.into(),
            url: format!("https://{site}.example/x"),
            fetched_at: None,
            version: Some(v.into()),
            baseline_version: None,
        };
        m.sources = vec![link("otomi", "v0.5"), link("kimochi", "v0.6")];
        apply::recompute_latest(&mut m);
        assert_eq!(m.latest_version.as_deref(), Some("v0.6"));
    }

    /// Puts an existing otomi link in the manifest (without fetching anything).
    fn link_otomi(l: &Lab, folder: &str) {
        edit_manifest_with(&l.root.join("common").join(folder), |m| {
            m.sources.push(SourceLink {
                site: "otomi".into(),
                url: OTOMI_PAGE.into(),
                fetched_at: Some(1),
                version: None,
                baseline_version: None,
            });
            m.meta_status = Some(MetaStatus {
                state: State::Linked,
                checked_at: 1,
                message: None,
                unlinked: false,
                unlinked_sites: Vec::new(),
                enrich_message: None,
            });
        })
        .unwrap();
    }

    /// Router with fake F95 window; also registered as the worker's F95 fetcher.
    fn f95_setup(l: &Lab) -> (Arc<F95Router>, Arc<F95Fake>) {
        let f95 = Arc::new(F95Fake {
            calls: Mutex::new(Vec::new()),
        });
        let (router, _) = f95_router(f95.clone());
        let router = Arc::new(router);
        l.state.meta.set_f95_fetcher(router.clone());
        (router, f95)
    }

    fn f95_candidates_path(l: &Lab, folder: &str) -> PathBuf {
        cache_dir(&l.root)
            .join("candidates")
            .join(format!("{folder}.f95.json"))
    }

    #[test]
    fn linked_game_without_f95_gets_f95_search() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        enable_f95(&l, true);
        let (router, f95) = f95_setup(&l);
        let id = gid(&l, "Tame It Too!");
        let out = process_game(&l.state, router.as_ref(), id).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
        let m = man(&l, "Tame It Too!");
        let sites: Vec<&str> = m.sources.iter().map(|s| s.site.as_str()).collect();
        assert!(
            sites.contains(&"f95") && sites.contains(&"otomi"),
            "{sites:?}"
        );
        assert_eq!(m.meta_status.unwrap().state, State::Linked);
        assert!(!f95_candidates_path(&l, "Tame It Too!").exists());
        assert!(
            f95.calls
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("/threads/223966/")),
            "F95-pagina opgehaald"
        );
    }

    #[test]
    fn f95_likely_writes_candidates_and_keeps_status() {
        let l = lab(&["Tame It"]);
        link_otomi(&l, "Tame It");
        enable_f95(&l, true);
        let (router, _) = f95_setup(&l);
        let id = gid(&l, "Tame It");
        let out = process_game(&l.state, router.as_ref(), id).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
        let m = man(&l, "Tame It");
        assert!(m.sources.iter().all(|s| s.site != "f95"), "{:?}", m.sources);
        assert_eq!(m.meta_status.unwrap().state, State::Linked);
        let text = fs::read_to_string(f95_candidates_path(&l, "Tame It")).unwrap();
        assert!(text.contains("f95zone.to"));
        assert!(!text.contains("<html"));
    }

    #[test]
    fn f95_candidates_are_readable() {
        let l = lab(&["Tame It"]);
        link_otomi(&l, "Tame It");
        let id = gid(&l, "Tame It");
        assert!(f95_candidates(&l.state, id).unwrap().is_empty());
        enable_f95(&l, true);
        let (router, _) = f95_setup(&l);
        process_game(&l.state, router.as_ref(), id).unwrap();
        let c = f95_candidates(&l.state, id).unwrap();
        assert!(!c.is_empty());
        assert!(c.iter().all(|r| r.candidate.site == "f95"), "{c:?}");
        assert!(f95_candidates(&l.state, 99_999).is_err());
    }

    #[test]
    fn f95_off_is_silent() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        let (router, f95) = f95_setup(&l);
        let id = gid(&l, "Tame It Too!");
        let out = process_game(&l.state, router.as_ref(), id);
        assert!(out.is_ok());
        assert!(f95.calls.lock().unwrap().is_empty(), "geen F95-verkeer");
        assert!(!f95_candidates_path(&l, "Tame It Too!").exists());
        let after = man(&l, "Tame It Too!");
        assert!(after.sources.iter().all(|s| s.site != "f95"));
        let st = after.meta_status.unwrap();
        assert_eq!(st.state, State::Linked);
        assert!(st.message.is_none());
        assert!(!process_f95_only(&l.state, router.as_ref(), id, false).unwrap());
        assert!(f95.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn f95_side_search_respects_user_unlink_and_search_errors() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        enable_f95(&l, true);
        let (router, f95) = f95_setup(&l);
        let id = gid(&l, "Tame It Too!");
        let failing: Arc<dyn Fetcher> = Arc::new(Fake::new(vec![(
            "https://f95zone.to/",
            Err(ScrapeError::LoginRequired),
        )]));
        l.state.meta.set_f95_fetcher(failing);
        let before = man(&l, "Tame It Too!");
        assert!(!process_f95_only(&l.state, router.as_ref(), id, false).unwrap());
        assert_eq!(man(&l, "Tame It Too!").meta_status, before.meta_status);
        edit_manifest_with(&l.root.join("common").join("Tame It Too!"), |m| {
            m.meta_status.as_mut().unwrap().unlinked = true;
        })
        .unwrap();
        l.state.meta.set_f95_fetcher(router.clone());
        assert!(!process_f95_only(&l.state, router.as_ref(), id, false).unwrap());
        assert!(f95.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn f95_only_job_adds_the_link() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        enable_f95(&l, true);
        let (router, _) = f95_setup(&l);
        let id = gid(&l, "Tame It Too!");
        assert_eq!(f95_backfill(&l.state).unwrap(), 1);
        struct Ui;
        impl MetaUi for Ui {
            fn changed(&self, _: i64) {}
            fn progress(&self, _: usize, _: usize) {}
        }
        l.state.meta.set_fetcher(&l.root, router.clone());
        assert!(run_next(&l.state, &Ui));
        let m = man(&l, "Tame It Too!");
        assert!(m.sources.iter().any(|s| s.site == "f95"));
        assert_eq!(f95_backfill(&l.state).unwrap(), 0);
        assert!(!l.state.meta.is_queued(id));
    }

    #[test]
    fn f95_backfill_queues_once() {
        let l = lab(&["Met F95", "Alleen Otomi", "Zelf Losgekoppeld"]);
        let dir = |f: &str| l.root.join("common").join(f);
        let link = |site: &str, url: &str| SourceLink {
            site: site.into(),
            url: url.into(),
            fetched_at: Some(1),
            version: None,
            baseline_version: None,
        };
        edit_manifest_with(&dir("Met F95"), |m| {
            m.sources.push(link("otomi", OTOMI_PAGE));
            m.sources.push(link("f95", "https://f95zone.to/threads/1/"));
        })
        .unwrap();
        edit_manifest_with(&dir("Alleen Otomi"), |m| {
            m.sources.push(link("otomi", OTOMI_PAGE));
        })
        .unwrap();
        edit_manifest_with(&dir("Zelf Losgekoppeld"), |m| {
            m.sources.push(link("otomi", OTOMI_PAGE));
            m.meta_status = Some(MetaStatus {
                state: State::Linked,
                checked_at: 1,
                message: None,
                unlinked: true,
                unlinked_sites: Vec::new(),
                enrich_message: None,
            });
        })
        .unwrap();
        assert_eq!(f95_backfill(&l.state).unwrap(), 1);
        assert_eq!(l.state.meta.queued(), vec![gid(&l, "Alleen Otomi")]);
        assert_eq!(f95_backfill(&l.state).unwrap(), 0);
        assert_eq!(l.state.meta.queued().len(), 1);
        let id = gid(&l, "Met F95");
        assert_eq!(l.state.meta.enqueue(&l.root, &[id]), 1);
        assert_eq!(
            l.state.meta.enqueue_kind(&l.root, &[id], JobKind::F95Only),
            0
        );
        assert_eq!(l.state.meta.queued().len(), 2);
    }

    #[test]
    fn has_f95_follows_the_links() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        let has = |l: &Lab| lock(&l.state).unwrap().as_ref().unwrap().games().unwrap()[0].has_f95;
        let dir = l.root.join("common").join("Tame It Too!");
        let sync = |l: &Lab| {
            let g = lock(&l.state).unwrap();
            g.as_ref().unwrap().sync_cover(&dir).unwrap();
        };
        sync(&l);
        assert!(!has(&l));
        edit_manifest_with(&dir, |m| {
            m.sources.push(SourceLink {
                site: "f95".into(),
                url: "https://f95zone.to/threads/223966/".into(),
                fetched_at: Some(1),
                version: None,
                baseline_version: None,
            });
        })
        .unwrap();
        sync(&l);
        assert!(has(&l));
        unlink(&l.state, gid(&l, "Tame It Too!"), "f95").unwrap();
        assert!(!has(&l));
    }

    #[test]
    fn summary_carries_metadata_and_unlink_removes_supplement_media() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        let dir = l.root.join("common").join("Tame It Too!");
        let media = dir.join("_media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("logo-1.png"), b"x").unwrap();
        edit_manifest_with(&dir, |m| {
            let x = |site: &str| super::super::ScrapedMeta {
                site: site.into(),
                url: format!("https://{site}.test/x"),
                title: "T".into(),
                role: super::super::Role::of_site(site),
                ..Default::default()
            };
            super::merge::merge(
                m,
                &super::super::ScrapedMeta {
                    publisher: Some("Pub".into()),
                    released: Some("2020".into()),
                    rating: Some(80),
                    tags: vec!["Zeta".into()],
                    ..x("vndb")
                },
                &apply::DownloadedMedia {
                    logo: Some("logo-1.png".into()),
                    ..Default::default()
                },
                1,
            );
        })
        .unwrap();
        let games = |l: &Lab| {
            let g = lock(&l.state).unwrap();
            g.as_ref().unwrap().sync_cover(&dir).unwrap();
            g.as_ref().unwrap().games().unwrap()
        };
        let g = &games(&l)[0];
        assert_eq!(g.released.as_deref(), Some("2020"));
        assert_eq!(g.rating, Some(80));
        assert!(g.tags.contains(&"Zeta".to_string()));
        assert!(g.sources.contains(&"vndb".to_string()));
        assert!(g.logo.as_deref().is_some_and(|p| p.ends_with("logo-1.png")));
        // Unlinking removes the own logo file and the tag.
        unlink(&l.state, gid(&l, "Tame It Too!"), "vndb").unwrap();
        assert!(!media.join("logo-1.png").exists());
        let g = &games(&l)[0];
        assert!(g.logo.is_none() && g.released.is_none());
        assert!(!g.tags.contains(&"Zeta".to_string()));
    }

    #[test]
    fn set_and_reset_field_refresh_the_summary() {
        let l = lab(&["Tame It Too!"]);
        let id = gid(&l, "Tame It Too!");
        let tags = |l: &Lab| {
            lock(&l.state).unwrap().as_ref().unwrap().games().unwrap()[0]
                .tags
                .clone()
        };
        set_field(&l.state, id, "tags", &serde_json::json!(["Mijn", "Tag"])).unwrap();
        assert_eq!(tags(&l), ["Mijn", "Tag"]);
        set_field(&l.state, id, "developer", &serde_json::json!("Ik")).unwrap();
        let dev = |l: &Lab| {
            lock(&l.state).unwrap().as_ref().unwrap().games().unwrap()[0]
                .developer
                .clone()
        };
        assert_eq!(dev(&l).as_deref(), Some("Ik"));
        reset_field(&l.state, id, "developer").unwrap();
        assert_eq!(
            dev(&l).as_deref(),
            Some("Ik"),
            "waarde blijft staan na terugzetten"
        );
    }

    #[test]
    fn f95_only_unlink_is_remembered_and_not_relinked() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        enable_f95(&l, true);
        let (router, f95) = f95_setup(&l);
        let id = gid(&l, "Tame It Too!");
        process_game(&l.state, router.as_ref(), id).unwrap();
        assert!(
            man(&l, "Tame It Too!")
                .sources
                .iter()
                .any(|s| s.site == "f95")
        );
        unlink(&l.state, id, "f95").unwrap();
        let m = man(&l, "Tame It Too!");
        assert!(m.sources.iter().all(|s| s.site != "f95"));
        assert_eq!(
            m.meta_status.unwrap().unlinked_sites,
            vec!["f95".to_string()]
        );
        f95.calls.lock().unwrap().clear();
        process_game(&l.state, router.as_ref(), id).unwrap();
        assert!(
            man(&l, "Tame It Too!")
                .sources
                .iter()
                .all(|s| s.site != "f95")
        );
        assert!(
            !f95.calls
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("latest_data"))
        );
        assert_eq!(f95_backfill(&l.state).unwrap(), 0);
        assert!(l.state.meta.queued().is_empty());
        // Manually linking again clears the marker.
        link_url(
            &l.state,
            router.as_ref(),
            id,
            "https://f95zone.to/threads/223966/",
        )
        .unwrap();
        let m = man(&l, "Tame It Too!");
        assert!(m.sources.iter().any(|s| s.site == "f95"));
        assert!(m.meta_status.unwrap().unlinked_sites.is_empty());
    }

    #[test]
    fn f95_backfill_once_runs_one_time_per_library() {
        let l = lab(&["Tame It Too!"]);
        link_otomi(&l, "Tame It Too!");
        assert_eq!(f95_backfill_once(&l.state).unwrap(), 1);
        l.state.meta.clear();
        assert_eq!(f95_backfill_once(&l.state).unwrap(), 0);
        assert!(l.state.meta.queued().is_empty());
    }

    // --- phase 6: MetaSource, registry, supplementary round, queue ---

    use crate::scrape::{HtmlSource, ScrapedMeta};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeSrc {
        id: &'static str,
        cands: Vec<Candidate>,
        direct: Option<Result<ScrapedMeta, ScrapeError>>,
        meta: Result<ScrapedMeta, ScrapeError>,
        searches: Arc<AtomicUsize>,
        fetches: Arc<AtomicUsize>,
    }

    impl MetaSource for FakeSrc {
        fn id(&self) -> &'static str {
            self.id
        }
        fn role(&self) -> Role {
            Role::of_site(self.id)
        }
        fn search(&self, _: &Local, _: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
            self.searches.fetch_add(1, Ordering::SeqCst);
            Ok(self.cands.clone())
        }
        fn direct(
            &self,
            _: &Local,
            _: &BTreeMap<String, String>,
            _: &dyn Fetcher,
        ) -> Option<Result<ScrapedMeta, ScrapeError>> {
            self.direct.clone()
        }
        fn fetch(&self, _: &Candidate, _: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            self.meta.clone()
        }
        fn owns_url(&self, url: &str) -> bool {
            url.starts_with("https://dl.test/")
        }
        fn image_hosts(&self) -> &'static [&'static str] {
            &["img.test"]
        }
    }

    fn cand(site: &str, title: &str) -> Candidate {
        Candidate {
            site: site.into(),
            title: title.into(),
            url: format!("https://dl.test/{site}/1"),
            thumb: None,
            developer: None,
            version: None,
            rj_code: None,
            raw_title: Some(title.into()),
        }
    }

    fn page(site: &str) -> ScrapedMeta {
        ScrapedMeta {
            site: site.into(),
            url: format!("https://dl.test/{site}/1"),
            title: "Monster Girl Town".into(),
            developer: Some("Circle".into()),
            description: Some(format!("Beschrijving van {site}")),
            tags: vec![format!("tag-{site}")],
            ..ScrapedMeta::default()
        }
    }

    /// (source, number of searches, number of fetches)
    fn fake_src(
        id: &'static str,
        cands: Vec<Candidate>,
        meta: Result<ScrapedMeta, ScrapeError>,
    ) -> (Box<dyn MetaSource>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (s, f) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let b = Box::new(FakeSrc {
            id,
            cands,
            direct: None,
            meta,
            searches: s.clone(),
            fetches: f.clone(),
        });
        (b, s, f)
    }

    fn set_sources(l: &Lab, f95: bool, off: &[&str]) {
        let mut st = crate::settings::Settings {
            f95_enabled: f95,
            ..Default::default()
        };
        for o in off {
            st.sources.insert(o.to_string(), false);
        }
        crate::settings::save(&l.state.settings_dir, &st).unwrap();
    }

    #[test]
    fn registry_has_the_html_sources_in_preference_order_with_defaults() {
        use crate::scrape::{registry, registry_all};
        let ids = |v: Vec<Box<dyn MetaSource>>| v.iter().map(|s| s.id()).collect::<Vec<_>>();
        let st = crate::settings::Settings::default();
        assert_eq!(
            ids(registry(&st)),
            ["kimochi", "otomi", "ryuu", "dlsite", "vndb"]
        );
        let mut on = st.clone();
        on.f95_enabled = true;
        on.sources.insert("otomi".into(), false);
        assert_eq!(
            ids(registry(&on)),
            ["f95", "kimochi", "ryuu", "dlsite", "vndb"]
        );
        // Manual search and testing can also reach a disabled source.
        assert_eq!(
            ids(registry_all(&on)),
            [
                "f95", "kimochi", "otomi", "ryuu", "dlsite", "vndb", "egs", "fanza", "bangumi"
            ]
        );
        assert!(
            registry(&st)
                .iter()
                .all(|s| s.role() == Role::of_site(s.id()) && !s.image_hosts().is_empty())
        );
    }

    #[test]
    fn sgdb_is_in_the_registry_only_with_a_key() {
        use crate::scrape::{registry, registry_all};
        let ids = |v: Vec<Box<dyn MetaSource>>| v.iter().map(|s| s.id()).collect::<Vec<_>>();
        let mut st = crate::settings::Settings::default();
        assert!(!ids(registry_all(&st)).contains(&"sgdb"));
        st.sgdb_api_key = Some("  ".into());
        assert!(!ids(registry_all(&st)).contains(&"sgdb"), "lege sleutel");
        st.sgdb_api_key = Some("sleutel".into());
        assert_eq!(ids(registry_all(&st)).last(), Some(&"sgdb"));
        // Off by default, until the user turns it on.
        assert!(!ids(registry(&st)).contains(&"sgdb"));
        st.sources.insert("sgdb".into(), true);
        assert!(ids(registry(&st)).contains(&"sgdb"));
    }

    #[test]
    fn html_adapter_searches_and_fetches_like_the_old_flow() {
        let f = town_fake();
        let reg = crate::scrape::registry(&crate::settings::Settings::default());
        let otomi = reg.iter().find(|s| s.id() == "otomi").unwrap();
        let local = Local {
            title: "Monster Girl Town",
            ..Local::default()
        };
        let cands = otomi.search(&local, &f).unwrap();
        assert!(!cands.is_empty());
        let meta = otomi.fetch(&cands[0], &f).unwrap();
        assert_eq!(meta.site, "otomi");
        assert!(otomi.owns_url(&meta.url));
        // A search error of the whole site is an error, not an empty list.
        let blocked = Fake::new(vec![(OTOMI_SEARCH, Err(ScrapeError::Blocked))]);
        assert_eq!(otomi.search(&local, &blocked), Err(ScrapeError::Blocked));
        let _ = HtmlSource(Box::new(crate::scrape::otomi::Otomi));
    }

    #[test]
    fn supplementary_pass_applies_only_sure_matches() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        // Certain: equal title. Doubt (remake brake) and a different title: nothing applied.
        let (sure, _, sure_fetch) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Ok(page("dlsite")),
        );
        let (likely, _, likely_fetch) = fake_src(
            "vndb",
            vec![cand("vndb", "Monster Girl Town Remake")],
            Ok(page("vndb")),
        );
        let (other, _, other_fetch) = fake_src(
            "egs",
            vec![cand("egs", "Totally Different Game")],
            Ok(page("egs")),
        );
        let rep = enrich_with(&l.state, &f, id, &[sure, likely, other]).unwrap();
        assert_eq!(rep.applied, 1);
        assert!(rep.errors.is_empty());
        assert_eq!(sure_fetch.load(Ordering::SeqCst), 1);
        assert_eq!(likely_fetch.load(Ordering::SeqCst), 0);
        assert_eq!(other_fetch.load(Ordering::SeqCst), 0);
        let m = man(&l, "Monster Girl Town");
        let sites: Vec<_> = m.sources.iter().map(|s| s.site.as_str()).collect();
        assert_eq!(sites, ["dlsite"]);
        assert_eq!(m.description.as_deref(), Some("Beschrijving van dlsite"));
        // Doubtful candidates are not kept.
        assert!(read_candidates(&l.root, "Monster Girl Town").is_empty());
        // The attempt is remembered.
        assert!(read_enriched(&l.root).contains_key("Monster Girl Town"));
    }

    #[test]
    fn direct_lookup_is_preferred_over_search() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let (searches, fetches) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let src: Box<dyn MetaSource> = Box::new(FakeSrc {
            id: "dlsite",
            cands: vec![cand("dlsite", "Monster Girl Town")],
            direct: Some(Ok(page("dlsite"))),
            meta: Err(ScrapeError::NotFound),
            searches: searches.clone(),
            fetches: fetches.clone(),
        });
        let rep = enrich_with(&l.state, &f, id, &[src]).unwrap();
        assert_eq!(rep.applied, 1);
        assert_eq!(searches.load(Ordering::SeqCst), 0);
        assert_eq!(fetches.load(Ordering::SeqCst), 0);
        assert_eq!(man(&l, "Monster Girl Town").sources.len(), 1);
    }

    #[test]
    fn one_failing_source_does_not_stop_the_others_and_is_reported() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let (bad, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Err(ScrapeError::Blocked),
        );
        let (good, _, _) = fake_src(
            "vndb",
            vec![cand("vndb", "Monster Girl Town")],
            Ok(page("vndb")),
        );
        let rep = enrich_with(&l.state, &f, id, &[bad, good]).unwrap();
        assert_eq!(rep.applied, 1);
        assert_eq!(rep.errors.len(), 1);
        assert_eq!(rep.errors[0].0, "dlsite");
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.iter().any(|s| s.site == "vndb"));
        let st = m.meta_status.unwrap();
        let msg = st.enrich_message.unwrap();
        assert!(msg.contains("dlsite"), "{msg}");
        assert_eq!(st.message, None);
        // A next round without error removes the message again.
        let (good2, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Ok(page("dlsite")),
        );
        enrich_with(&l.state, &f, id, &[good2]).unwrap();
        assert_eq!(
            man(&l, "Monster Girl Town")
                .meta_status
                .unwrap()
                .enrich_message,
            None
        );
    }

    #[test]
    fn artwork_source_runs_last_and_only_fills_missing_images() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let mut art = page("sgdb");
        art.cover = Some("https://img.test/cover.png".into());
        art.logo = Some("https://img.test/logo.png".into());
        art.hero = Some("https://img.test/hero.png".into());
        art.description = Some("moet genegeerd worden".into());
        let (sgdb, _, _) = fake_src("sgdb", vec![cand("sgdb", "Monster Girl Town")], Ok(art));
        let (dl, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Ok(page("dlsite")),
        );
        // sgdb is first in the list but runs after the supplementary source.
        let rep = enrich_with(&l.state, &f, id, &[sgdb, dl]).unwrap();
        assert_eq!(rep.applied, 2);
        let m = man(&l, "Monster Girl Town");
        let media = m.media.unwrap();
        assert!(media.logo.is_some() && media.hero.is_some() && media.cover.is_some());
        assert_eq!(m.description.as_deref(), Some("Beschrijving van dlsite"));
        assert_eq!(f.byte_calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn artwork_cover_replaces_a_fallback_cover_but_not_a_real_one() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        // Source without a cover but with screenshots: the first screenshot becomes the fallback cover.
        let mut dl_page = page("dlsite");
        dl_page.screenshots = vec!["https://img.test/s1.png".into()];
        let (dl, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Ok(dl_page),
        );
        enrich_with(&l.state, &f, id, &[dl]).unwrap();
        let old = man(&l, "Monster Girl Town").media.unwrap();
        assert_eq!(old.cover_url, old.screenshot_urls.first().cloned());
        let mut art = page("sgdb");
        art.cover = Some("https://img.test/grid.png".into());
        let (sgdb, _, _) = fake_src("sgdb", vec![cand("sgdb", "Monster Girl Town")], Ok(art));
        enrich_with(&l.state, &f, id, &[sgdb]).unwrap();
        let media = man(&l, "Monster Girl Town").media.unwrap();
        assert_eq!(
            media.cover_url.as_deref(),
            Some("https://img.test/grid.png")
        );
        // Now the cover is real: a new sgdb cover no longer replaces it.
        let mut art = page("sgdb");
        art.cover = Some("https://img.test/grid2.png".into());
        let (sgdb, _, _) = fake_src("sgdb", vec![cand("sgdb", "Monster Girl Town")], Ok(art));
        enrich_with(&l.state, &f, id, &[sgdb]).unwrap();
        let media = man(&l, "Monster Girl Town").media.unwrap();
        assert_eq!(
            media.cover_url.as_deref(),
            Some("https://img.test/grid.png")
        );
    }

    #[test]
    fn user_unlinked_games_and_sites_are_skipped() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let (src, searches, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Ok(page("dlsite")),
        );
        let srcs = vec![src];
        enrich_with(&l.state, &f, id, &srcs).unwrap();
        // The user unlinks DLsite: it does not come back.
        unlink(&l.state, id, "dlsite").unwrap();
        let before = searches.load(Ordering::SeqCst);
        enrich_with(&l.state, &f, id, &srcs).unwrap();
        assert_eq!(searches.load(Ordering::SeqCst), before);
        assert!(man(&l, "Monster Girl Town").sources.is_empty());
        // Metadata cleared: the whole round is skipped.
        clear_metadata(&l.state, id).unwrap();
        enrich_with(&l.state, &f, id, &srcs).unwrap();
        assert_eq!(searches.load(Ordering::SeqCst), before);
    }

    struct Quiet2;
    impl MetaUi for Quiet2 {
        fn changed(&self, _: i64) {}
        fn progress(&self, _: usize, _: usize) {}
    }

    fn queue_json(l: &Lab) -> serde_json::Value {
        let t = fs::read_to_string(queue_path(&l.root)).unwrap();
        serde_json::from_str(&t).unwrap()
    }

    #[test]
    fn queue_survives_a_restart_without_duplicates() {
        let l = lab(&["Aa", "Bb", "Cc"]);
        l.state
            .meta
            .set_fetcher(&l.root, Arc::new(Fake::new(vec![])));
        let ids = [gid(&l, "Aa"), gid(&l, "Bb"), gid(&l, "Cc")];
        l.state.meta.enqueue(&l.root, &ids);
        sync_queue(&l.state);
        let j = queue_json(&l);
        assert_eq!(j["jobs"].as_array().unwrap().len(), 3);
        assert!(run_next(&l.state, &Quiet2));
        // One done, two left.
        let j = queue_json(&l);
        assert_eq!(j["jobs"].as_array().unwrap().len(), 2);
        assert_eq!(j["done"], 1);
        assert_eq!(j["total"], 3);
        let left = l.state.meta.queued();
        // Restart: memory gone, file stays.
        l.state.meta.clear();
        assert!(l.state.meta.queued().is_empty());
        ensure_queue_loaded(&l.state);
        assert_eq!(l.state.meta.queued(), left);
        let st = l.state.meta.queue_status();
        assert_eq!((st.queued, st.done, st.total), (2, 1, 3));
        // Scheduling again gives no duplicates.
        assert_eq!(l.state.meta.enqueue(&l.root, &ids), 1);
        assert_eq!(l.state.meta.queued().len(), 3);
        // A second read-in round neither.
        ensure_queue_loaded(&l.state);
        assert_eq!(l.state.meta.queued().len(), 3);
        // Continuing empties the file.
        assert!(run_next(&l.state, &Quiet2));
        assert!(run_next(&l.state, &Quiet2));
        assert!(run_next(&l.state, &Quiet2));
        assert!(!run_next(&l.state, &Quiet2));
        let j = queue_json(&l);
        assert!(j["jobs"].as_array().unwrap().is_empty());
        assert_eq!(j["done"], 0);
    }

    #[test]
    fn queue_file_with_unknown_games_drops_them() {
        let l = lab(&["Aa"]);
        fs::create_dir_all(cache_dir(&l.root)).unwrap();
        fs::write(
            queue_path(&l.root),
            r#"{"jobs":["Aa","Weg"],"enrichOnly":["Aa"],"done":1,"total":3,"paused":false}"#,
        )
        .unwrap();
        ensure_queue_loaded(&l.state);
        assert_eq!(l.state.meta.queued(), vec![gid(&l, "Aa")]);
        let st = l.state.meta.queue_status();
        assert_eq!((st.done, st.total), (1, 2));
        assert_eq!(
            relock(&l.state.meta.queue).jobs.front().unwrap().2,
            JobKind::Enrich
        );
    }

    #[test]
    fn paused_queue_hands_out_nothing_and_stays_paused_after_restart() {
        let l = lab(&["Aa", "Bb"]);
        l.state
            .meta
            .set_fetcher(&l.root, Arc::new(Fake::new(vec![])));
        let ids = [gid(&l, "Aa"), gid(&l, "Bb")];
        l.state.meta.enqueue(&l.root, &ids);
        set_queue_paused(&l.state, true);
        assert!(!run_next(&l.state, &Quiet2));
        assert_eq!(l.state.meta.queued().len(), 2);
        assert_eq!(queue_json(&l)["paused"], true);
        l.state.meta.clear();
        ensure_queue_loaded(&l.state);
        assert!(l.state.meta.queue_status().paused);
        assert!(!run_next(&l.state, &Quiet2));
        set_queue_paused(&l.state, false);
        assert!(run_next(&l.state, &Quiet2));
        assert_eq!(queue_json(&l)["paused"], false);
    }

    #[test]
    fn read_only_library_never_writes_the_queue_file() {
        let first = lab(&["Aa"]);
        let second = Library::open(&first.root, "pc-b").unwrap();
        assert!(second.read_only());
        let st = AppState::new(first.root.join("cfg2"), Some(second), None);
        let id = lock(&st)
            .unwrap()
            .as_ref()
            .unwrap()
            .game_id_by_folder("Aa")
            .unwrap()
            .unwrap();
        st.meta.enqueue(&first.root, &[id]);
        set_queue_paused(&st, true);
        sync_queue(&st);
        assert!(!queue_path(&first.root).exists());
    }

    #[test]
    fn enrich_all_queues_linked_and_stale_games_but_not_unlinked_or_recent() {
        let l = lab(&["Aa", "Bb", "Cc", "Dd"]);
        link_otomi(&l, "Aa");
        let d = gid(&l, "Dd");
        clear_metadata(&l.state, d).unwrap();
        note_enriched(&l.root, "Cc");
        // Without a supplementary source on the command does nothing (dlsite and vndb are on by default).
        set_sources(&l, false, &["dlsite", "vndb"]);
        assert_eq!(enrich_all(&l.state), Ok(0));
        assert!(l.state.meta.queued().is_empty());
        assert_eq!(queue_enrichment(&l.state), Ok(2));
        let jobs: Vec<(i64, JobKind)> = relock(&l.state.meta.queue)
            .jobs
            .iter()
            .map(|(_, i, k)| (*i, *k))
            .collect();
        assert!(jobs.contains(&(gid(&l, "Aa"), JobKind::Enrich)));
        assert!(jobs.contains(&(gid(&l, "Bb"), JobKind::Full)));
        let j = queue_json(&l);
        assert_eq!(j["enrichOnly"], serde_json::json!(["Aa"]));
        // An old attempt counts again.
        let mut map = read_enriched(&l.root);
        map.insert("Cc".into(), now() - ENRICH_RETRY_SECS - 10);
        write_atomic(
            &enriched_path(&l.root),
            &serde_json::to_string(&map).unwrap(),
        )
        .unwrap();
        l.state.meta.clear();
        assert_eq!(queue_enrichment(&l.state), Ok(3));
    }

    #[test]
    fn enqueue_kind_precedence_with_enrich() {
        let l = lab(&["Aa"]);
        let id = gid(&l, "Aa");
        let kind = || relock(&l.state.meta.queue).jobs.front().unwrap().2;
        l.state.meta.enqueue_kind(&l.root, &[id], JobKind::F95Only);
        l.state.meta.enqueue_kind(&l.root, &[id], JobKind::Enrich);
        assert_eq!(kind(), JobKind::Full);
        l.state.meta.clear();
        l.state.meta.enqueue_kind(&l.root, &[id], JobKind::Enrich);
        l.state.meta.enqueue_kind(&l.root, &[id], JobKind::F95Only);
        assert_eq!(kind(), JobKind::Enrich);
    }

    #[test]
    fn manual_site_search_reaches_a_disabled_source_and_rejects_unknown_ones() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        set_sources(&l, false, &["otomi"]);
        let f = town_fake();
        let r = search_site(&l.state, &f, id, "otomi", Some("Monster Girl Town")).unwrap();
        assert!(!r.candidates.is_empty());
        assert!(search_site(&l.state, &f, id, "nope", None).is_err());
        let e = search_site(&l.state, &f, id, "f95", None).unwrap_err();
        assert!(code_msg(&e).contains(F95_DISABLED_CODE));
        assert!(test_source(&l.state, &f, "otomi").is_ok());
        assert!(test_source(&l.state, &f, "nope").is_err());
    }

    #[test]
    fn test_source_for_disabled_f95_makes_no_request() {
        let l = lab(&["Monster Girl Town"]);
        let f = Fake::new(vec![]);
        let e = test_source(&l.state, &f, "f95").unwrap_err();
        assert!(code_msg(&e).contains(F95_DISABLED_CODE));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn library_error_of_one_source_is_recorded_and_the_others_continue() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let (bad, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Err(ScrapeError::Library("schijf weg".into())),
        );
        let (good, _, _) = fake_src(
            "vndb",
            vec![cand("vndb", "Monster Girl Town")],
            Ok(page("vndb")),
        );
        let rep = enrich_with(&l.state, &f, id, &[bad, good]).unwrap();
        assert_eq!(rep.applied, 1);
        assert_eq!(rep.errors.len(), 1);
        assert!(read_enriched(&l.root).contains_key("Monster Girl Town"));
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert!(st.enrich_message.unwrap().contains("dlsite"));
    }

    #[test]
    fn enrich_errors_never_touch_the_main_message() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let dir = l.root.join("common").join("Monster Girl Town");
        set_status(
            &l.state,
            &dir,
            State::NeedsChoice,
            Some("Hoofdmelding".into()),
            false,
        )
        .unwrap();
        let f = Fake::new(vec![]);
        let (bad, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Err(ScrapeError::Blocked),
        );
        enrich_with(&l.state, &f, id, &[bad]).unwrap();
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert_eq!(st.message.as_deref(), Some("Hoofdmelding"));
        assert!(st.enrich_message.is_some());
        // A clean round only clears the own message.
        let (none, _, _) = fake_src("dlsite", vec![], Ok(page("dlsite")));
        enrich_with(&l.state, &f, id, &[none]).unwrap();
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert_eq!(st.message.as_deref(), Some("Hoofdmelding"));
        assert_eq!(st.enrich_message, None);
        // The UI sees both.
        set_status(
            &l.state,
            &dir,
            State::NeedsChoice,
            Some("Hoofdmelding".into()),
            false,
        )
        .unwrap();
        let (bad, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Err(ScrapeError::Blocked),
        );
        enrich_with(&l.state, &f, id, &[bad]).unwrap();
        let msg = status(&l.state, id).unwrap().message.unwrap();
        assert!(
            msg.contains("Hoofdmelding") && msg.contains("dlsite"),
            "{msg}"
        );
    }

    /// A blocked FANZA costs one request in total, writes no message per game and
    /// is then in the list of skipped sources; a new attempt clears that.
    #[test]
    fn blocked_fanza_costs_one_request_and_no_per_game_message() {
        struct Login(AtomicUsize);
        impl Fetcher for Login {
            fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
                Err(ScrapeError::NotFound)
            }
            fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
                Err(ScrapeError::NotFound)
            }
            fn send(
                &self,
                _: &crate::scrape::fetch::Request,
                _: usize,
            ) -> Result<(String, String), ScrapeError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok((
                    "<html></html>".into(),
                    "https://accounts.dmm.co.jp/service/login/password".into(),
                ))
            }
        }
        crate::scrape::fanza::reset_blocked();
        let l = lab(&["Monster Girl Town", "Tame It Too!"]);
        let f = Login(AtomicUsize::new(0));
        let src =
            || -> Vec<Box<dyn MetaSource>> { vec![Box::new(crate::scrape::fanza::Fanza::new())] };
        for name in ["Monster Girl Town", "Tame It Too!"] {
            let rep = enrich_with(&l.state, &f, gid(&l, name), &src()).unwrap();
            assert!(rep.errors.is_empty(), "{:?}", rep.errors);
            let st = man(&l, name).meta_status;
            assert!(st.is_none_or(|s| s.enrich_message.is_none()));
        }
        // Searching does PC and doujin: on the first block it stops after one request.
        assert_eq!(f.0.load(Ordering::SeqCst), 1);
        assert_eq!(blocked_sources(), ["fanza"]);
        assert_eq!(l.state.meta.queue_status().blocked_sources, ["fanza"]);
        // A different setting or the Test button is a new attempt.
        crate::scrape::fanza::reset_blocked();
        assert!(blocked_sources().is_empty());
        let before = f.0.load(Ordering::SeqCst);
        assert!(crate::scrape::fanza::Fanza::new().test(&f).is_err());
        assert_eq!(f.0.load(Ordering::SeqCst), before + 1);
        crate::scrape::fanza::reset_blocked();
    }

    #[test]
    fn disabled_html_source_is_not_searched_by_the_main_pass() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        set_sources(&l, false, &["otomi"]);
        let f = town_fake();
        let out = process_game(&l.state, &f, id).unwrap();
        assert_eq!(f.count(OTOMI_SEARCH), 0);
        assert_eq!(out, Outcome::NotFound);
        // On again: just link.
        set_sources(&l, false, &[]);
        assert!(matches!(
            process_game(&l.state, &f, id).unwrap(),
            Outcome::Linked { .. }
        ));
        // Off after linking: the existing link stays, but is not fetched.
        set_sources(&l, false, &["otomi"]);
        let before = f.count(OTOMI_PAGE);
        process_game(&l.state, &f, id).unwrap();
        assert_eq!(f.count(OTOMI_PAGE), before);
        assert_eq!(man(&l, "Monster Girl Town").sources.len(), 1);
    }

    #[test]
    fn manual_link_accepts_a_url_of_any_registry_source_with_its_role() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        link_otomi(&l, "Monster Girl Town");
        edit_manifest_with(&l.root.join("common").join("Monster Girl Town"), |m| {
            m.description = Some("Hoofdbeschrijving".into());
            m.field_sources.insert("description".into(), "otomi".into());
        })
        .unwrap();
        let f = Fake::new(vec![]);
        let mut meta = page("dlsite");
        meta.description = Some("moet niet winnen".into());
        meta.released = Some("2020-01-02".into());
        let (src, _, fetches) = fake_src("dlsite", vec![], Ok(meta));
        let reg = vec![src];
        let rep = link_extra_with(&l.state, &f, id, "https://dl.test/dlsite/1", &reg).unwrap();
        assert!(rep.fields_set.contains(&"released".to_string()));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.iter().any(|s| s.site == "dlsite"));
        assert!(m.sources.iter().any(|s| s.site == "otomi"));
        // Supplementary role: the primary source keeps its description, empty fields are filled.
        assert_eq!(m.description.as_deref(), Some("Hoofdbeschrijving"));
        assert_eq!(m.released.as_deref(), Some("2020-01-02"));
        // A URL from nobody is refused; manual linking is allowed even after earlier unlinking.
        let err = link_extra_with(&l.state, &f, id, "https://elders.test/x", &reg).unwrap_err();
        assert!(err.starts_with(URL_UNKNOWN_CODE));
        unlink(&l.state, id, "dlsite").unwrap();
        link_extra_with(&l.state, &f, id, "https://dl.test/dlsite/1", &reg).unwrap();
        let st = man(&l, "Monster Girl Town").meta_status.unwrap();
        assert!(st.unlinked_sites.is_empty());
    }

    // --- final review phase 6 ---

    fn add_links(l: &Lab, folder: &str, links: &[(&str, &str)]) {
        edit_manifest_with(&l.root.join("common").join(folder), |m| {
            for (site, url) in links {
                m.sources.push(SourceLink {
                    site: (*site).into(),
                    url: (*url).into(),
                    fetched_at: Some(1),
                    version: None,
                    baseline_version: None,
                });
            }
        })
        .unwrap();
    }

    fn state_of(l: &Lab, folder: &str) -> Option<State> {
        man(l, folder).meta_status.map(|s| s.state)
    }

    #[test]
    fn promoted_supplementary_only_game_is_not_an_unknown_source() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let (vndb, _, _) = fake_src(
            "vndb",
            vec![cand("vndb", "Monster Girl Town")],
            Ok(page("vndb")),
        );
        enrich_with(&l.state, &f, id, &[vndb]).unwrap();
        assert_eq!(man(&l, "Monster Girl Town").sources[0].site, "vndb");
        // Refreshing (the main round) must not mark the vndb link as unknown.
        let out = process_game_with(&l.state, &f, id, true).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
        assert_ne!(state_of(&l, "Monster Girl Town"), Some(State::Error));
        let m = man(&l, "Monster Girl Town");
        assert!(m.meta_status.and_then(|s| s.message).is_none());
        assert_eq!(m.sources[0].site, "vndb");
    }

    #[test]
    fn disabled_f95_with_a_supplementary_link_does_not_error() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        set_sources(&l, false, &[]);
        add_links(
            &l,
            "Monster Girl Town",
            &[
                ("f95", "https://f95zone.to/threads/1/"),
                ("dlsite", "https://dl.test/dlsite/1"),
            ],
        );
        let f = Fake::new(vec![]);
        let out = process_game_with(&l.state, &f, id, false).unwrap();
        assert!(matches!(out, Outcome::Linked { .. }), "{out:?}");
        assert_ne!(state_of(&l, "Monster Girl Town"), Some(State::Error));
    }

    #[test]
    fn artwork_only_game_still_gets_the_main_search() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        add_links(
            &l,
            "Monster Girl Town",
            &[("sgdb", "https://dl.test/sgdb/1")],
        );
        let f = town_fake();
        let out = process_game(&l.state, &f, id).unwrap();
        assert_eq!(
            out,
            Outcome::Linked {
                site: "otomi".into()
            }
        );
        let m = man(&l, "Monster Girl Town");
        assert!(m.sources.iter().any(|s| s.site == "otomi"));
        assert_ne!(m.meta_status.map(|s| s.state), Some(State::Error));
    }

    #[test]
    fn status_reports_the_supplementary_fields_with_provenance() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        let f = Fake::new(vec![]);
        let mut meta = page("dlsite");
        meta.publisher = Some("Uitgever".into());
        meta.released = Some("2020-01-02".into());
        meta.rating = Some(77);
        meta.age_rating = Some("R18".into());
        meta.alt_titles = vec!["MGT".into()];
        meta.external_ids.insert("rj".into(), "RJ123456".into());
        meta.logo = Some("https://img.test/logo.png".into());
        let (src, _, _) = fake_src(
            "dlsite",
            vec![cand("dlsite", "Monster Girl Town")],
            Ok(meta),
        );
        enrich_with(&l.state, &f, id, &[src]).unwrap();
        let s = status(&l.state, id).unwrap();
        assert_eq!(s.extra.publisher.as_deref(), Some("Uitgever"));
        assert_eq!(s.extra.released.as_deref(), Some("2020-01-02"));
        assert_eq!(s.extra.rating, Some(77));
        assert_eq!(s.extra.age_rating.as_deref(), Some("R18"));
        assert_eq!(s.extra.alt_titles, ["MGT"]);
        assert_eq!(
            s.extra.external_ids.get("rj").map(String::as_str),
            Some("RJ123456")
        );
        assert!(s.extra.has_logo && !s.extra.has_hero);
        assert_eq!(
            s.field_sources.get("publisher").map(String::as_str),
            Some("dlsite")
        );
        assert_eq!(
            s.field_sources.get("externalIds.rj").map(String::as_str),
            Some("dlsite")
        );
        assert_eq!(
            s.field_sources.get("logo").map(String::as_str),
            Some("dlsite")
        );
    }

    #[test]
    fn scan_all_does_not_skip_a_game_with_only_an_artwork_link() {
        let l = lab(&["Alleen Sgdb", "Met Vndb"]);
        add_links(&l, "Alleen Sgdb", &[("sgdb", "https://dl.test/sgdb/1")]);
        add_links(&l, "Met Vndb", &[("vndb", "https://dl.test/vndb/1")]);
        assert_eq!(scan_all(&l.state).unwrap(), 1);
        assert_eq!(l.state.meta.queued(), vec![gid(&l, "Alleen Sgdb")]);
    }

    fn f95_cands_file(l: &Lab, folder: &str) -> PathBuf {
        let p = candidates_path(&l.root, folder, Some(F95_VARIANT)).unwrap();
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "{\"checkedAt\":1,\"candidates\":[]}").unwrap();
        assert!(p.is_file());
        p
    }

    #[test]
    fn clear_metadata_and_unlink_f95_drop_the_f95_candidates() {
        let l = lab(&["Monster Girl Town"]);
        let id = gid(&l, "Monster Girl Town");
        add_links(
            &l,
            "Monster Girl Town",
            &[
                ("otomi", OTOMI_PAGE),
                ("f95", "https://f95zone.to/threads/1/"),
            ],
        );
        let p = f95_cands_file(&l, "Monster Girl Town");
        // Unlinking another site leaves the F95 candidates.
        unlink(&l.state, id, "otomi").unwrap();
        assert!(p.is_file());
        unlink(&l.state, id, "f95").unwrap();
        assert!(!p.exists());
        let p = f95_cands_file(&l, "Monster Girl Town");
        clear_metadata(&l.state, id).unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn manual_f95_link_drops_the_f95_candidates() {
        let l = lab(&["Tame It Too!"]);
        enable_f95(&l, true);
        let f95 = Arc::new(F95Fake {
            calls: Mutex::new(Vec::new()),
        });
        let (router, _) = f95_router(f95);
        let id = gid(&l, "Tame It Too!");
        let p = f95_cands_file(&l, "Tame It Too!");
        link_url(&l.state, &router, id, "https://f95zone.to/threads/223966/").unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn corrupt_queue_file_is_kept_until_a_real_change() {
        let l = lab(&["Aa"]);
        let path = queue_path(&l.root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ dit is geen json").unwrap();
        ensure_queue_loaded(&l.state);
        sync_queue(&l.state);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ dit is geen json");
        // A real change does overwrite.
        l.state.meta.enqueue(&l.root, &[gid(&l, "Aa")]);
        sync_queue(&l.state);
        assert_eq!(queue_json(&l)["jobs"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn concurrent_sync_never_overwrites_the_queue_before_it_is_restored() {
        let l = lab(&["Aa", "Bb"]);
        let ids = [gid(&l, "Aa"), gid(&l, "Bb")];
        l.state.meta.enqueue(&l.root, &ids);
        sync_queue(&l.state);
        let saved = fs::read_to_string(queue_path(&l.root)).unwrap();
        for _ in 0..200 {
            fs::write(queue_path(&l.root), &saved).unwrap();
            l.state.meta.clear();
            std::thread::scope(|s| {
                s.spawn(|| ensure_queue_loaded(&l.state));
                s.spawn(|| sync_queue(&l.state));
            });
            assert_eq!(queue_json(&l)["jobs"].as_array().unwrap().len(), 2);
        }
    }
}
