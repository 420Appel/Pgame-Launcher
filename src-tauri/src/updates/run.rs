//! The update check itself: F95 versions via `checker.php` (layer 1), the pages of kimochi,
//! otomi and ryuu at most once a week, and then a single notification if there are games with an update.
//! Only `game.json` is written (via `edit_manifest_with` under the `MetaWork.edit` slot)
//! and `.launcher\update_check.json`, both with `write_atomic`.

use super::f95check::{check_f95_report, thread_id_from_url};
use super::status::update_status;
use crate::commands::{AppState, lock};
use crate::fsops::write_atomic;
use crate::i18n::{tr, trn};
use crate::library::edit_manifest_with;
use crate::manifest::{self, GameManifest, SourceLink};
use crate::scrape::apply::{self, normalize_site_version, recompute_latest};
use crate::scrape::fetch::{MAX_PAGE_BYTES, PAGE_TTL_SECS};
use crate::scrape::worker::{self, code_msg};
use crate::scrape::{Fetcher, ScrapeError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const BUSY_CODE: &str = "[BUSY]";
/// Main sites whose page is re-read (F95 goes via `checker.php`).
const PAGE_SITES: [&str; 3] = ["kimochi", "otomi", "ryuu"];
const MAX_ERRORS: usize = 20;
const STATE_FILE: &str = "update_check.json";

/// State of the update check in `AppState`.
#[derive(Default)]
pub struct UpdateState {
    /// A check is running (daily or "Nu controleren").
    pub running: AtomicBool,
    /// One plain HTTP fetcher for `checker.php`, so that the 3 s limiter keeps applying.
    pub checker: Mutex<Option<Arc<crate::scrape::HttpFetcher>>>,
}

impl UpdateState {
    /// The shared fetcher for `checker.php`: plain HTTP, without cache and without login.
    pub fn checker_http(&self) -> Result<Arc<crate::scrape::HttpFetcher>, String> {
        let mut slot = self.checker.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(f) = slot.as_ref() {
            return Ok(f.clone());
        }
        let f = Arc::new(crate::scrape::HttpFetcher::new(None).map_err(|e| e.to_string())?);
        *slot = Some(f.clone());
        Ok(f)
    }
}

/// `.launcher\update_check.json`.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckFile {
    /// Last run in which at least one source answered (or there was nothing to check).
    pub last_run: Option<i64>,
    /// Last attempt, including a failed one: the background check then waits 30 minutes.
    pub last_attempt: Option<i64>,
    pub last_notified_count: usize,
    /// Short messages from the last run.
    pub last_errors: Vec<String>,
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join(".launcher").join(STATE_FILE)
}

pub fn read_state(root: &Path) -> CheckFile {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_state(root: &Path, s: &CheckFile) -> std::io::Result<()> {
    let p = state_path(root);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(&p, &serde_json::to_string_pretty(s).unwrap_or_default())
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    /// Number of sources read (F95 threads and pages together).
    pub checked: usize,
    /// Number of games with an update label afterwards.
    pub updates: usize,
    pub errors: Vec<String>,
}

/// What the check reports outward; in the app events and a Windows notification, in tests a log.
pub trait CheckUi {
    fn progress(&self, done: usize, total: usize);
    /// `game.json` of this game has changed.
    fn changed(&self, game_id: i64);
    /// Layer 3: refresh the metadata of this game (the thread page).
    fn refresh(&self, root: &Path, game_id: i64);
    /// One notification: `count` games have an update.
    fn notify(&self, count: usize);
}

pub struct NoUi;

impl CheckUi for NoUi {
    fn progress(&self, _: usize, _: usize) {}
    fn changed(&self, _: i64) {}
    fn refresh(&self, _: &Path, _: i64) {}
    fn notify(&self, _: usize) {}
}

/// Text for the notification.
pub fn notify_texts(count: usize) -> (String, String) {
    (
        tr("updates.notify_title", &[]),
        trn("updates.notify_body", count as u64, &[]),
    )
}

struct BusyGuard<'a>(&'a AtomicBool);

impl<'a> BusyGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Option<BusyGuard<'a>> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| BusyGuard(flag))
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct Cand {
    id: i64,
    dir: PathBuf,
    sources: Vec<SourceLink>,
}

/// Outcome of one change to a source link.
#[derive(Default, Clone, Copy)]
struct Stored {
    version_changed: bool,
    manifest_changed: bool,
    update: bool,
}

/// Is this still the same library as the one the run started with?
fn same_library(state: &AppState, root: &Path) -> bool {
    lock(state)
        .ok()
        .is_some_and(|g| g.as_ref().is_some_and(|l| l.root() == root))
}

fn push_error(errors: &mut Vec<String>, msg: String) {
    if errors.len() < MAX_ERRORS {
        errors.push(msg);
    } else if errors.len() == MAX_ERRORS {
        errors.push(tr("updates.more_errors", &[]));
    }
}

/// All games with at least one main source, with their folder. Read-only is an error.
fn collect(state: &AppState) -> Result<(PathBuf, Vec<Cand>), String> {
    let guard = lock(state)?;
    let lib = guard.as_ref().ok_or_else(|| tr("err.no_library", &[]))?;
    if lib.read_only() {
        return Err(code_msg(&ScrapeError::ReadOnly));
    }
    let root = lib.root().to_path_buf();
    let games = lib.games().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for g in games {
        let Ok(Some(dir)) = lib.game_dir(g.id) else {
            continue;
        };
        let Ok(Some(m)) = manifest::read_manifest(&dir) else {
            continue;
        };
        if m.sources
            .iter()
            .any(|s| crate::scrape::Role::of_site(&s.site) == crate::scrape::Role::Main)
        {
            out.push(Cand {
                id: g.id,
                dir,
                sources: m.sources,
            });
        }
    }
    Ok((root, out))
}

/// Records the version (and/or the read time) of the link with `site` in `game.json`.
/// `version = None` leaves the version as it is (e.g. a page without a version).
fn store_link(
    state: &AppState,
    cand: &Cand,
    site: &str,
    version: Option<&str>,
    fetched_at: Option<i64>,
) -> Result<Stored, String> {
    let _edit = state.meta.edit.lock().unwrap_or_else(|p| p.into_inner());
    let guard = lock(state)?;
    let lib = guard.as_ref().ok_or_else(|| tr("err.no_library", &[]))?;
    apply::prepare(lib, &cand.dir).map_err(|e| code_msg(&e))?;
    let stored = edit_manifest_with(&cand.dir, |m: &mut GameManifest| {
        let before = m.clone();
        let mut s = Stored::default();
        if let Some(link) = m.sources.iter_mut().find(|l| l.site == site) {
            if let Some(v) = version {
                s.version_changed = link
                    .version
                    .as_deref()
                    .and_then(normalize_site_version)
                    .as_deref()
                    != Some(v);
                // Only write on a real change: an older spelling ("v0.5") stays.
                if s.version_changed {
                    link.version = Some(v.to_string());
                }
                // Ruling R1: the baseline is the version we saw the first time.
                if link.baseline_version.is_none() {
                    link.baseline_version = Some(v.to_string());
                }
            }
            if let Some(t) = fetched_at {
                link.fetched_at = Some(t);
            }
            recompute_latest(m);
        }
        s.manifest_changed = *m != before;
        s.update = update_status(m).is_some();
        s
    })
    .map_err(|e| e.to_string())?;
    if stored.manifest_changed {
        let _ = lib.sync_cover(&cand.dir);
    }
    Ok(stored)
}

fn is_due(link: &SourceLink, now: i64) -> bool {
    link.fetched_at
        .is_none_or(|t| now.saturating_sub(t) >= PAGE_TTL_SECS as i64)
}

/// Runs a check: F95 via `checker.php`, the other main sites at most weekly, then the
/// notification. `f` must fetch `checker.php` over plain HTTP (see `CheckerRouter`).
pub fn run_check_with(
    state: &AppState,
    f: &dyn Fetcher,
    now: i64,
    ui: &dyn CheckUi,
) -> Result<CheckReport, String> {
    let Some(_busy) = BusyGuard::acquire(&state.updates.running) else {
        return Err(format!("{BUSY_CODE} {}", tr("updates.busy", &[])));
    };
    let (root, cands) = collect(state)?;
    let settings = crate::settings::load(&state.settings_dir);
    let sources = worker::all_sources();
    let mut report = CheckReport::default();

    // What there is to do.
    let mut by_thread: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, c) in cands.iter().enumerate() {
        if let Some(id) = c
            .sources
            .iter()
            .find(|s| s.site == "f95")
            .and_then(|s| thread_id_from_url(&s.url))
        {
            by_thread.entry(id).or_default().push(i);
        }
    }
    let mut pages: Vec<(usize, SourceLink)> = Vec::new();
    for (i, c) in cands.iter().enumerate() {
        for l in &c.sources {
            if PAGE_SITES.contains(&l.site.as_str())
                && settings.source_enabled(&l.site)
                && is_due(l, now)
            {
                pages.push((i, l.clone()));
            }
        }
    }
    let total = by_thread.len() + pages.len();
    let mut done = 0usize;
    ui.progress(0, total);

    // Layer 1: F95.
    let mut f95_changed: Vec<usize> = Vec::new();
    if !by_thread.is_empty() {
        let ids: Vec<u64> = by_thread.keys().copied().collect();
        let res = check_f95_report(f, &ids, &mut |n| {
            done += n;
            ui.progress(done, total);
        });
        for e in res.errors {
            push_error(&mut report.errors, e);
        }
        report.checked += res.versions.len();
        for (thread, version) in res.versions {
            // "Unknown" (no version) and empty values leave the game untouched.
            let Some(v) = version.as_deref().and_then(normalize_site_version) else {
                continue;
            };
            for &i in &by_thread[&thread] {
                if !same_library(state, &root) {
                    return Ok(report);
                }
                let c = &cands[i];
                match store_link(state, c, "f95", Some(&v), None) {
                    Ok(s) => {
                        if s.manifest_changed {
                            ui.changed(c.id);
                        }
                        if s.version_changed && s.update {
                            f95_changed.push(i);
                        }
                    }
                    Err(e) => push_error(&mut report.errors, format!("{}: {e}", c.id)),
                }
            }
        }
        // If F95 stopped here, the rest of the ids count as handled.
        done = by_thread.len();
        ui.progress(done, total);
    }

    // Other main sites: the page, at most once a week.
    let mut blocked: Vec<String> = Vec::new();
    for (i, link) in &pages {
        done += 1;
        ui.progress(done, total);
        if blocked.contains(&link.site) {
            continue;
        }
        if !same_library(state, &root) {
            return Ok(report);
        }
        let c = &cands[*i];
        let Some(src) = sources.iter().find(|s| s.id() == link.site) else {
            continue;
        };
        let read = f
            .get_text_fresh(&link.url, MAX_PAGE_BYTES)
            .and_then(|(html, final_url)| {
                if !src.owns_url(&final_url) {
                    return Err(ScrapeError::Network(tr("scrape.redirect_foreign", &[])));
                }
                src.parse_page(&html, &final_url)
            });
        match read {
            Ok(meta) => {
                report.checked += 1;
                let v = meta.version.as_deref().and_then(normalize_site_version);
                match store_link(state, c, &link.site, v.as_deref(), Some(now)) {
                    Ok(s) => {
                        if s.manifest_changed {
                            ui.changed(c.id);
                        }
                    }
                    Err(e) => push_error(&mut report.errors, format!("{}: {e}", c.id)),
                }
            }
            Err(ScrapeError::Blocked) => {
                blocked.push(link.site.clone());
                push_error(
                    &mut report.errors,
                    tr("updates.site_blocked", &[("site", &link.site)]),
                );
            }
            Err(e) => push_error(
                &mut report.errors,
                tr(
                    "updates.site_error",
                    &[("site", &link.site), ("error", &e.to_string())],
                ),
            ),
        }
    }

    // The library was switched during the run: write or report nothing more.
    if !same_library(state, &root) {
        return Ok(report);
    }

    // Layer 3: only games that got a new F95 version with an update label.
    for i in f95_changed {
        ui.refresh(&root, cands[i].id);
    }

    // Count what has a label now.
    report.updates = cands
        .iter()
        .filter(|c| {
            manifest::read_manifest(&c.dir)
                .ok()
                .flatten()
                .is_some_and(|m| update_status(&m).is_some())
        })
        .count();

    let mut file = read_state(&root);
    // A run in which no source answered does not count as the day's run: the
    // background check tries again after 30 minutes.
    if report.checked > 0 || total == 0 {
        file.last_run = Some(now);
    }
    file.last_attempt = Some(now);
    file.last_errors = report
        .errors
        .iter()
        .map(|e| e.chars().take(200).collect())
        .collect();
    if report.updates > 0 && report.updates != file.last_notified_count {
        ui.notify(report.updates);
    }
    file.last_notified_count = report.updates;
    if let Err(e) = write_state(&root, &file) {
        eprintln!("updatecontrole: toestand opslaan mislukt: {e}");
    }
    Ok(report)
}

/// `run_check_with` without progress or notification.
pub fn run_check(state: &AppState, f: &dyn Fetcher, now: i64) -> Result<CheckReport, String> {
    run_check_with(state, f, now, &NoUi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::game_json;
    use crate::library::Library;
    use crate::manifest::read_manifest;
    use crate::model::Engine;
    use std::collections::HashMap;
    use std::fs;

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_800_000_000;
    const OTOMI_URL: &str = "https://otomi-games.com/monster-girl-town/";

    fn f95_url(id: u64) -> String {
        format!("https://f95zone.to/threads/some-game.{id}/")
    }

    fn link(site: &str, url: &str, version: Option<&str>, fetched: Option<i64>) -> SourceLink {
        SourceLink {
            site: site.into(),
            url: url.into(),
            fetched_at: fetched,
            version: version.map(Into::into),
            baseline_version: version.map(Into::into),
        }
    }

    struct Lab {
        _d: tempfile::TempDir,
        state: Arc<AppState>,
        root: PathBuf,
    }

    /// Games: (folder, local version, sources).
    fn lab(games: &[(&str, &str, Vec<SourceLink>)]) -> Lab {
        let d = tempfile::tempdir().unwrap();
        for (g, v, sources) in games {
            let dir = d.path().join("common").join(g);
            fs::create_dir_all(dir.join(v)).unwrap();
            fs::write(dir.join(v).join("Game.exe"), b"x").unwrap();
            let mut m: GameManifest =
                serde_json::from_str(&game_json(g, g, v, Engine::Unknown)).unwrap();
            m.versions[0].version = Some(v.to_string());
            m.sources = sources.clone();
            recompute_latest(&mut m);
            fs::write(dir.join("game.json"), manifest::to_json(&m)).unwrap();
        }
        let mut lib = Library::open(d.path(), "pc-a").unwrap();
        lib.rescan().unwrap();
        let state = Arc::new(AppState::new(d.path().join("cfg"), Some(lib), None));
        let root = d.path().to_path_buf();
        Lab { _d: d, state, root }
    }

    fn man(l: &Lab, folder: &str) -> GameManifest {
        read_manifest(&l.root.join("common").join(folder))
            .unwrap()
            .unwrap()
    }

    /// Fetcher with fixed responses: `checker.php` from `f95`, pages from `pages`.
    struct Fake {
        f95: Mutex<HashMap<u64, String>>,
        f95_error: Mutex<Option<ScrapeError>>,
        pages: Mutex<HashMap<String, Result<String, ScrapeError>>>,
        urls: Mutex<Vec<String>>,
        on_request: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                f95: Mutex::new(HashMap::new()),
                f95_error: Mutex::new(None),
                pages: Mutex::new(HashMap::new()),
                urls: Mutex::new(Vec::new()),
                on_request: Mutex::new(None),
            }
        }
        fn with_f95(self, v: &[(u64, &str)]) -> Fake {
            for (i, s) in v {
                self.f95.lock().unwrap().insert(*i, s.to_string());
            }
            self
        }
        fn count(&self, needle: &str) -> usize {
            self.urls
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.contains(needle))
                .count()
        }
    }

    impl Fetcher for Fake {
        fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError> {
            self.get_text_fresh(url, max).map(|t| t.0)
        }
        fn get_text_fresh(&self, url: &str, _max: usize) -> Result<(String, String), ScrapeError> {
            self.urls.lock().unwrap().push(url.to_string());
            if let Some(cb) = self.on_request.lock().unwrap().as_ref() {
                cb();
            }
            if url.contains("checker.php") {
                if let Some(e) = self.f95_error.lock().unwrap().clone() {
                    return Err(e);
                }
                let ids: Vec<u64> = url
                    .split("threads=")
                    .nth(1)
                    .unwrap()
                    .split(',')
                    .map(|s| s.parse().unwrap())
                    .collect();
                let map = self.f95.lock().unwrap();
                let found: Vec<String> = ids
                    .iter()
                    .filter_map(|i| map.get(i).map(|v| format!("\"{i}\":\"{v}\"")))
                    .collect();
                if ids.len() == 1 && found.is_empty() {
                    return Err(ScrapeError::NotFound);
                }
                return Ok((
                    format!("{{\"status\":\"ok\",\"msg\":{{{}}}}}", found.join(",")),
                    url.to_string(),
                ));
            }
            match self.pages.lock().unwrap().get(url) {
                Some(Ok(h)) => Ok((h.clone(), url.to_string())),
                Some(Err(e)) => Err(e.clone()),
                None => Err(ScrapeError::NotFound),
            }
        }
        fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            Err(ScrapeError::NotFound)
        }
    }

    #[derive(Default)]
    struct Log {
        notified: Mutex<Vec<usize>>,
        changed: Mutex<Vec<i64>>,
        refreshed: Mutex<Vec<i64>>,
        progress: Mutex<Vec<(usize, usize)>>,
    }

    impl CheckUi for Log {
        fn progress(&self, d: usize, t: usize) {
            self.progress.lock().unwrap().push((d, t));
        }
        fn changed(&self, id: i64) {
            self.changed.lock().unwrap().push(id);
        }
        fn refresh(&self, _: &Path, id: i64) {
            self.refreshed.lock().unwrap().push(id);
        }
        fn notify(&self, n: usize) {
            self.notified.lock().unwrap().push(n);
        }
    }

    fn two_f95_games() -> Lab {
        lab(&[
            (
                "Alpha",
                "0.5",
                vec![link("f95", &f95_url(111), Some("v0.5"), Some(1))],
            ),
            (
                "Beta",
                "1.0",
                vec![link("f95", &f95_url(222), Some("v1.0"), Some(1))],
            ),
        ])
    }

    #[test]
    fn run_updates_versions_and_notifies_once() {
        let l = two_f95_games();
        let f = Fake::new().with_f95(&[(111, "v0.6"), (222, "v1.0")]);
        let ui = Log::default();
        let r = run_check_with(&l.state, &f, NOW, &ui).unwrap();
        assert_eq!(r.updates, 1);
        assert_eq!(r.checked, 2);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        let a = man(&l, "Alpha");
        assert_eq!(a.sources[0].version.as_deref(), Some("0.6"));
        assert_eq!(a.latest_version.as_deref(), Some("0.6"));
        assert_eq!(man(&l, "Beta").sources[0].version.as_deref(), Some("v1.0"));
        assert_eq!(*ui.notified.lock().unwrap(), [1]);
        let id = lock(&l.state)
            .unwrap()
            .as_ref()
            .unwrap()
            .game_id_by_folder("Alpha")
            .unwrap()
            .unwrap();
        assert_eq!(
            *ui.changed.lock().unwrap(),
            [id],
            "alleen de gewijzigde game"
        );
        // Layer 3: only the game with a new version and a label.
        assert_eq!(*ui.refreshed.lock().unwrap(), [id]);
        // The label is in the list immediately (index updated).
        let games = lock(&l.state).unwrap().as_ref().unwrap().games().unwrap();
        let upd: Vec<_> = games.iter().filter(|g| g.update.is_some()).collect();
        assert_eq!(upd.len(), 1);
        assert_eq!(upd[0].title, "Alpha");
        // Second run with the same result: no new notification, no new layer 3.
        let r2 = run_check_with(&l.state, &f, NOW + DAY, &ui).unwrap();
        assert_eq!(r2.updates, 1);
        assert_eq!(*ui.notified.lock().unwrap(), [1]);
        assert_eq!(ui.refreshed.lock().unwrap().len(), 1);
        assert_eq!(
            read_state(&l.root),
            CheckFile {
                last_run: Some(NOW + DAY),
                last_attempt: Some(NOW + DAY),
                last_notified_count: 1,
                last_errors: vec![],
            }
        );
        // A second game with an update: the count changes, so one notification again.
        f.f95.lock().unwrap().insert(222, "v2.0".into());
        let r3 = run_check_with(&l.state, &f, NOW + 2 * DAY, &ui).unwrap();
        assert_eq!(r3.updates, 2);
        assert_eq!(*ui.notified.lock().unwrap(), [1, 2]);
    }

    #[test]
    fn no_updates_no_notification() {
        let l = two_f95_games();
        let f = Fake::new().with_f95(&[(111, "v0.5"), (222, "v1.0")]);
        let ui = Log::default();
        let r = run_check_with(&l.state, &f, NOW, &ui).unwrap();
        assert_eq!(r.updates, 0);
        assert!(ui.notified.lock().unwrap().is_empty());
        assert!(ui.changed.lock().unwrap().is_empty(), "niets geschreven");
        assert!(ui.refreshed.lock().unwrap().is_empty());
    }

    #[test]
    fn incomparable_version_is_stored_raw_with_baseline() {
        let l = lab(&[(
            "Gamma",
            "Ep.2 P2",
            vec![SourceLink {
                site: "f95".into(),
                url: f95_url(333),
                fetched_at: Some(1),
                version: None,
                baseline_version: None,
            }],
        )]);
        let f = Fake::new().with_f95(&[(333, "Ep.2 P2")]);
        let r = run_check(&l.state, &f, NOW).unwrap();
        // First time seen: baseline equals the version, so no label.
        let m = man(&l, "Gamma");
        assert_eq!(m.sources[0].version.as_deref(), Some("Ep.2 P2"));
        assert_eq!(m.sources[0].baseline_version.as_deref(), Some("Ep.2 P2"));
        assert_eq!(r.updates, 0);
        // The site later reports a different version: label "andere versie".
        f.f95.lock().unwrap().insert(333, "Ep.2 P3".into());
        let r = run_check(&l.state, &f, NOW + DAY).unwrap();
        let m = man(&l, "Gamma");
        assert_eq!(m.sources[0].version.as_deref(), Some("Ep.2 P3"));
        assert_eq!(m.sources[0].baseline_version.as_deref(), Some("Ep.2 P2"));
        assert_eq!(r.updates, 1);
        assert_eq!(
            update_status(&m).unwrap().kind,
            crate::updates::status::UpdateKind::Different
        );
    }

    #[test]
    fn long_versions_are_trimmed_to_64_chars() {
        let l = lab(&[(
            "Delta",
            "1.0",
            vec![link("f95", &f95_url(1), Some("v1.0"), Some(1))],
        )]);
        let long = format!("  {}  ", "x".repeat(100));
        let f = Fake::new().with_f95(&[(1, &long)]);
        run_check(&l.state, &f, NOW).unwrap();
        let v = man(&l, "Delta").sources[0].version.clone().unwrap();
        assert_eq!(v.chars().count(), 64);
    }

    #[test]
    fn missing_thread_skipped() {
        let l = lab(&[
            (
                "Alpha",
                "0.5",
                vec![link("f95", &f95_url(111), Some("v0.5"), Some(1))],
            ),
            (
                "Beta",
                "1.0",
                vec![link("f95", &f95_url(222), Some("v1.0"), Some(1))],
            ),
            (
                "Gone",
                "1.0",
                vec![link("f95", &f95_url(333), Some("v1.0"), Some(1))],
            ),
        ]);
        let f = Fake::new().with_f95(&[(111, "v0.6"), (222, "v1.1")]);
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert_eq!(r.updates, 2);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        let g = man(&l, "Gone");
        assert_eq!(g.sources[0].version.as_deref(), Some("v1.0"));
        assert!(g.meta_status.is_none(), "geen foutstatus op de game");
        assert_eq!(man(&l, "Alpha").sources[0].version.as_deref(), Some("0.6"));
        assert_eq!(man(&l, "Beta").sources[0].version.as_deref(), Some("1.1"));
    }

    #[test]
    fn unknown_version_leaves_the_game_alone() {
        let l = two_f95_games();
        let f = Fake::new().with_f95(&[(111, "Unknown"), (222, "Unknown")]);
        let ui = Log::default();
        let r = run_check_with(&l.state, &f, NOW, &ui).unwrap();
        assert_eq!(r.updates, 0);
        assert!(ui.changed.lock().unwrap().is_empty());
        assert_eq!(man(&l, "Alpha").sources[0].version.as_deref(), Some("v0.5"));
    }

    #[test]
    fn read_only_library_does_nothing() {
        let first = two_f95_games();
        let second = Library::open(&first.root, "pc-b").unwrap();
        assert!(second.read_only());
        let st = AppState::new(first.root.join("cfg2"), Some(second), None);
        let f = Fake::new().with_f95(&[(111, "v0.6")]);
        let ui = Log::default();
        let e = run_check_with(&st, &f, NOW, &ui).unwrap_err();
        assert!(e.starts_with(worker::READ_ONLY_CODE), "{e}");
        assert!(f.urls.lock().unwrap().is_empty(), "geen verzoek");
        assert_eq!(
            man(&first, "Alpha").sources[0].version.as_deref(),
            Some("v0.5")
        );
        assert!(!state_path(&first.root).exists());
        assert!(ui.notified.lock().unwrap().is_empty());
        assert!(!st.updates.running.load(Ordering::SeqCst), "vlag weer vrij");
    }

    fn otomi_game(fetched: i64) -> Lab {
        lab(&[(
            "Monster Girl Town",
            "1.0",
            vec![link("otomi", OTOMI_URL, Some("Ver.1.0"), Some(fetched))],
        )])
    }

    fn otomi_page(version: &str) -> String {
        let html = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scrape/otomi/game.html"),
        )
        .unwrap();
        // Turn the version line of the sample page into `version`.
        let re_start = html.find("Version:").expect("versieregel in fixture");
        let end = html[re_start..].find('<').unwrap() + re_start;
        format!("{}Version: {}{}", &html[..re_start], version, &html[end..])
    }

    #[test]
    fn otomi_page_read_at_most_weekly() {
        let page = otomi_page("1.0");
        // Read 2 days ago: no request.
        let l = otomi_game(NOW - 2 * DAY);
        let f = Fake::new();
        f.pages
            .lock()
            .unwrap()
            .insert(OTOMI_URL.into(), Ok(page.clone()));
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert_eq!(f.count("otomi-games.com"), 0);
        assert_eq!(r.checked, 0);
        // 8 days ago: one request, and the read time is updated.
        let l = otomi_game(NOW - 8 * DAY);
        let f = Fake::new();
        f.pages.lock().unwrap().insert(OTOMI_URL.into(), Ok(page));
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert_eq!(f.count("otomi-games.com"), 1);
        assert_eq!(r.checked, 1);
        assert_eq!(
            man(&l, "Monster Girl Town").sources[0].fetched_at,
            Some(NOW)
        );
        // Immediately afterwards again: not once more.
        run_check(&l.state, &f, NOW + DAY).unwrap();
        assert_eq!(f.count("otomi-games.com"), 1);
    }

    #[test]
    fn otomi_new_version_gives_a_label() {
        let l = otomi_game(NOW - 8 * DAY);
        let f = Fake::new();
        f.pages
            .lock()
            .unwrap()
            .insert(OTOMI_URL.into(), Ok(otomi_page("1.2")));
        let ui = Log::default();
        let r = run_check_with(&l.state, &f, NOW, &ui).unwrap();
        let m = man(&l, "Monster Girl Town");
        assert_eq!(
            m.sources[0].version.as_deref(),
            Some("1.2"),
            "{:?}",
            r.errors
        );
        assert_eq!(r.updates, 1, "lokaal 1.0, site 1.2");
        assert_eq!(*ui.notified.lock().unwrap(), [1]);
        // Layer 3 is only for F95.
        assert!(ui.refreshed.lock().unwrap().is_empty());
    }

    #[test]
    fn challenge_stops_f95_with_message() {
        let l = lab(&[
            (
                "Alpha",
                "0.5",
                vec![link("f95", &f95_url(111), Some("v0.5"), Some(1))],
            ),
            (
                "Monster Girl Town",
                "1.0",
                vec![link("otomi", OTOMI_URL, Some("Ver.1.0"), None)],
            ),
        ]);
        let f = Fake::new();
        *f.f95_error.lock().unwrap() = Some(ScrapeError::Blocked);
        f.pages
            .lock()
            .unwrap()
            .insert(OTOMI_URL.into(), Ok(otomi_page("1.2")));
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert!(
            r.errors.contains(&tr("scrape.f95_verify", &[])),
            "{:?}",
            r.errors
        );
        assert_eq!(
            f.count("checker.php"),
            1,
            "F95 stopt na de eerste weigering"
        );
        // The other sites are checked.
        assert_eq!(f.count("otomi-games.com"), 1);
        assert_eq!(
            man(&l, "Monster Girl Town").sources[0].version.as_deref(),
            Some("1.2")
        );
        assert_eq!(man(&l, "Alpha").sources[0].version.as_deref(), Some("v0.5"));
    }

    #[test]
    fn blocked_page_site_is_reported_and_skipped() {
        let l = otomi_game(NOW - 8 * DAY);
        let f = Fake::new();
        f.pages
            .lock()
            .unwrap()
            .insert(OTOMI_URL.into(), Err(ScrapeError::Blocked));
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert_eq!(r.errors, [tr("updates.site_blocked", &[("site", "otomi")])]);
        assert_eq!(
            man(&l, "Monster Girl Town").sources[0].version.as_deref(),
            Some("Ver.1.0")
        );
    }

    #[test]
    fn supplementary_sites_are_never_checked() {
        let l = lab(&[(
            "Alpha",
            "0.5",
            vec![link("vndb", "https://vndb.org/v1", Some("9.9"), None)],
        )]);
        let f = Fake::new();
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert!(f.urls.lock().unwrap().is_empty());
        assert_eq!((r.checked, r.updates), (0, 0));
    }

    #[test]
    fn second_run_while_busy_is_refused() {
        let l = two_f95_games();
        let f = Fake::new().with_f95(&[(111, "v0.6")]);
        // During the first request someone tries to start a second run.
        let state = l.state.clone();
        let inner: Arc<Mutex<Option<Result<CheckReport, String>>>> = Arc::new(Mutex::new(None));
        let slot = inner.clone();
        let f2 = Arc::new(Fake::new());
        *f.on_request.lock().unwrap() = Some(Box::new(move || {
            let mut s = slot.lock().unwrap();
            if s.is_none() {
                *s = Some(run_check(&state, f2.as_ref(), NOW));
            }
        }));
        let first = run_check(&l.state, &f, NOW);
        assert!(first.is_ok());
        let second = inner.lock().unwrap().take().unwrap();
        let e = second.unwrap_err();
        assert!(e.starts_with(BUSY_CODE), "{e}");
        // After that it is allowed again.
        *f.on_request.lock().unwrap() = None;
        assert!(run_check(&l.state, &f, NOW + 1).is_ok());
    }

    #[test]
    fn version_spelling_does_not_flip_between_runs() {
        // Already recorded by the scraper as "0.5" (without v); the checker says "v0.6".
        let l = lab(&[(
            "Alpha",
            "0.5",
            vec![link("f95", &f95_url(111), Some("0.5"), Some(1))],
        )]);
        let f = Fake::new().with_f95(&[(111, "v0.6")]);
        let ui = Log::default();
        run_check_with(&l.state, &f, NOW, &ui).unwrap();
        let path = l.root.join("common").join("Alpha").join("game.json");
        let first = fs::read(&path).unwrap();
        assert_eq!(man(&l, "Alpha").sources[0].version.as_deref(), Some("0.6"));
        assert_eq!(ui.refreshed.lock().unwrap().len(), 1);
        assert_eq!(ui.changed.lock().unwrap().len(), 1);
        run_check_with(&l.state, &f, NOW + DAY, &ui).unwrap();
        assert_eq!(fs::read(&path).unwrap(), first, "geen tweede schrijfactie");
        assert_eq!(ui.refreshed.lock().unwrap().len(), 1, "laag 3 één keer");
        assert_eq!(
            ui.changed.lock().unwrap().len(),
            1,
            "geen tweede meta-changed"
        );
    }

    #[test]
    fn failed_run_keeps_last_run_and_retries_after_30_minutes() {
        use crate::updates::schedule::{RETRY_SECS, should_run};
        let l = two_f95_games();
        let f = Fake::new();
        *f.f95_error.lock().unwrap() = Some(ScrapeError::Blocked);
        let r = run_check(&l.state, &f, NOW).unwrap();
        assert_eq!(r.checked, 0);
        let st = read_state(&l.root);
        assert_eq!(st.last_run, None);
        assert_eq!(st.last_attempt, Some(NOW));
        assert_eq!(st.last_errors, [tr("scrape.f95_verify", &[])]);
        assert!(!should_run(&l.state, NOW + RETRY_SECS - 1));
        assert!(should_run(&l.state, NOW + RETRY_SECS));
        // One source answers: the run counts.
        *f.f95_error.lock().unwrap() = None;
        f.f95.lock().unwrap().insert(111, "v0.5".into());
        run_check(&l.state, &f, NOW + RETRY_SECS).unwrap();
        let st = read_state(&l.root);
        assert_eq!(st.last_run, Some(NOW + RETRY_SECS));
        assert!(st.last_errors.is_empty());
        assert!(!should_run(&l.state, NOW + RETRY_SECS + 3600));
    }

    #[test]
    fn library_switch_mid_run_skips_state_write() {
        let l = two_f95_games();
        let f = Fake::new().with_f95(&[(111, "v0.6"), (222, "v1.0")]);
        let d2 = tempfile::tempdir().unwrap();
        let other = Library::open(d2.path(), "pc-a").unwrap();
        let slot = Mutex::new(Some(other));
        let state = l.state.clone();
        *f.on_request.lock().unwrap() = Some(Box::new(move || {
            if let Some(o) = slot.lock().unwrap().take() {
                *lock(&state).unwrap() = Some(o);
            }
        }));
        let ui = Log::default();
        run_check_with(&l.state, &f, NOW, &ui).unwrap();
        assert!(!state_path(&l.root).exists());
        assert!(!state_path(d2.path()).exists());
        assert!(ui.notified.lock().unwrap().is_empty());
    }

    #[test]
    fn progress_ends_at_total() {
        let l = two_f95_games();
        let f = Fake::new().with_f95(&[(111, "v0.6"), (222, "v1.0")]);
        let ui = Log::default();
        run_check_with(&l.state, &f, NOW, &ui).unwrap();
        let p = ui.progress.lock().unwrap();
        assert_eq!(p.first(), Some(&(0, 2)));
        assert_eq!(p.last(), Some(&(2, 2)));
    }
}
