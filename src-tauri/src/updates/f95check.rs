//! F95Zone version check (layer 1): `checker.php` returns the version of at most 100 threads per
//! request, anonymously (no login needed) and over plain HTTP. The response contains no
//! personal data and is never stored.

use crate::i18n::tr;
use crate::scrape::{Fetcher, ScrapeError};
use std::collections::HashMap;
use std::sync::Arc;

/// This many threads per request (the F95 limit).
pub const BATCH: usize = 100;
const CHECKER_URL: &str = "https://f95zone.to/sam/checker.php";
const MAX_BYTES: usize = 256 * 1024;
/// After this many network errors in a row, per-id retrying stops.
const MAX_CONSECUTIVE_FAILS: usize = 3;

/// Thread id from `https://f95zone.to/threads/<slug>.<id>/` or `.../threads/<id>/`.
pub fn thread_id_from_url(url: &str) -> Option<u64> {
    let u = reqwest::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https")
        || !matches!(u.host_str(), Some("f95zone.to" | "www.f95zone.to"))
    {
        return None;
    }
    let mut seg = u.path_segments()?;
    if seg.next()? != "threads" {
        return None;
    }
    let slug = seg.next()?;
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let id = match slug.rsplit_once('.') {
        Some((_, id)) => id,
        None => slug,
    };
    if digits(id) { id.parse().ok() } else { None }
}

/// Reads a response from `checker.php`. "Unknown" (or empty) means: no version known.
/// An error response ("Thread not found") yields an empty map; only unreadable JSON is an error.
pub fn parse_checker(body: &str) -> Result<HashMap<u64, Option<String>>, ScrapeError> {
    let bad = || ScrapeError::Network(tr("updates.checker_invalid", &[]));
    let v: serde_json::Value = serde_json::from_str(body.trim()).map_err(|_| bad())?;
    let status = v.get("status").and_then(|s| s.as_str()).ok_or_else(bad)?;
    if status != "ok" {
        return Ok(HashMap::new());
    }
    let Some(msg) = v.get("msg").and_then(|m| m.as_object()) else {
        return Err(bad());
    };
    let mut out = HashMap::new();
    for (k, val) in msg {
        let Ok(id) = k.parse::<u64>() else { continue };
        let version = val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            .map(str::to_string);
        out.insert(id, version);
    }
    Ok(out)
}

/// Outcome of the check: versions per thread plus what went wrong.
#[derive(Debug, Default)]
pub struct F95Check {
    pub versions: HashMap<u64, Option<String>>,
    /// F95 asked for verification: the check stopped there.
    pub blocked: bool,
    /// Messages for ids that could not be read because of an error.
    pub errors: Vec<String>,
}

fn batch_url(ids: &[u64]) -> String {
    let list: Vec<String> = ids.iter().map(u64::to_string).collect();
    format!("{CHECKER_URL}?threads={}", list.join(","))
}

enum Batch {
    Ok(HashMap<u64, Option<String>>),
    Blocked,
    NotFound,
    Failed(String),
}

fn fetch_batch(f: &dyn Fetcher, ids: &[u64]) -> Batch {
    match f.get_text_fresh(&batch_url(ids), MAX_BYTES) {
        Ok((body, _)) => match parse_checker(&body) {
            Ok(m) => Batch::Ok(m),
            Err(e) => Batch::Failed(e.to_string()),
        },
        Err(ScrapeError::Blocked) => Batch::Blocked,
        Err(ScrapeError::NotFound) => Batch::NotFound,
        Err(e) => Batch::Failed(e.to_string()),
    }
}

/// Like `check_f95`, with the outcome per error. `on_ids` receives the number of
/// handled ids after each request. A failed batch of more than one id is repeated per id, so that one
/// deleted thread does not take the rest down with it; a thread that does not exist is skipped.
pub fn check_f95_report(f: &dyn Fetcher, ids: &[u64], on_ids: &mut dyn FnMut(usize)) -> F95Check {
    let mut ids: Vec<u64> = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let mut out = F95Check::default();
    for chunk in ids.chunks(BATCH) {
        match fetch_batch(f, chunk) {
            Batch::Ok(m) => {
                out.versions.extend(m);
                on_ids(chunk.len());
            }
            Batch::Blocked => {
                out.blocked = true;
                out.errors.push(tr("scrape.f95_verify", &[]));
                return out;
            }
            Batch::NotFound if chunk.len() == 1 => on_ids(1),
            Batch::Failed(e) if chunk.len() == 1 => {
                out.errors.push(e);
                on_ids(1);
            }
            Batch::NotFound | Batch::Failed(_) => {
                if !retry_single(f, chunk, &mut out, on_ids) {
                    return out;
                }
            }
        }
    }
    out
}

/// Tries each id separately. Returns `false` if it must stop (verification, or too many errors).
fn retry_single(
    f: &dyn Fetcher,
    ids: &[u64],
    out: &mut F95Check,
    on_ids: &mut dyn FnMut(usize),
) -> bool {
    let mut fails = 0;
    for id in ids {
        match fetch_batch(f, &[*id]) {
            Batch::Ok(m) => {
                fails = 0;
                out.versions.extend(m);
            }
            Batch::NotFound => fails = 0,
            Batch::Blocked => {
                out.blocked = true;
                out.errors.push(tr("scrape.f95_verify", &[]));
                return false;
            }
            Batch::Failed(e) => {
                fails += 1;
                out.errors.push(e);
                if fails >= MAX_CONSECUTIVE_FAILS {
                    return false;
                }
            }
        }
        on_ids(1);
    }
    true
}

/// Version per thread id (`None` = "Unknown"); ids that are missing do not exist (anymore) or failed.
pub fn check_f95(f: &dyn Fetcher, ids: &[u64]) -> HashMap<u64, Option<String>> {
    check_f95_report(f, ids, &mut |_| {}).versions
}

/// Always sends `checker.php` over plain HTTP (works without login; the hidden F95 window is
/// not needed for that) and everything else to the normal router.
pub struct CheckerRouter {
    checker: Arc<dyn Fetcher>,
    rest: Arc<dyn Fetcher>,
}

impl CheckerRouter {
    pub fn new(checker: Arc<dyn Fetcher>, rest: Arc<dyn Fetcher>) -> CheckerRouter {
        CheckerRouter { checker, rest }
    }

    fn pick(&self, url: &str) -> &dyn Fetcher {
        let is_checker = reqwest::Url::parse(url).is_ok_and(|u| {
            u.scheme() == "https"
                && matches!(u.host_str(), Some("f95zone.to"))
                && u.path() == "/sam/checker.php"
        });
        if is_checker {
            self.checker.as_ref()
        } else {
            self.rest.as_ref()
        }
    }
}

impl Fetcher for CheckerRouter {
    fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError> {
        self.pick(url).get_text(url, max)
    }
    fn get_text_with_url(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        self.pick(url).get_text_with_url(url, max)
    }
    fn get_text_fresh(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        self.pick(url).get_text_fresh(url, max)
    }
    fn get_bytes(&self, url: &str, max: usize) -> Result<(Vec<u8>, String), ScrapeError> {
        self.pick(url).get_bytes(url, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/scrape/f95zone")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn parse_checker_ok() {
        let m = parse_checker(&fixture("checker_ok.json")).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[&223966].as_deref(), Some("v0.13.0.239"));
        assert_eq!(m[&141777].as_deref(), Some("v0.2.1 Public"));
        assert_eq!(m[&1].as_deref(), Some("Final"));
    }

    #[test]
    fn parse_checker_not_found() {
        assert!(
            parse_checker(&fixture("checker_not_found.json"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parse_checker_garbage_is_an_error() {
        assert!(parse_checker("<html>").is_err());
        assert!(parse_checker(r#"{"status":"ok"}"#).is_err());
    }

    #[test]
    fn unknown_is_none() {
        let m =
            parse_checker(r#"{"status":"ok","msg":{"5":"Unknown","6":"v1","7":"  "}}"#).unwrap();
        assert_eq!(m[&5], None);
        assert_eq!(m[&6].as_deref(), Some("v1"));
        assert_eq!(m[&7], None);
    }

    #[test]
    fn thread_ids_from_urls() {
        let id = |u| thread_id_from_url(u);
        assert_eq!(
            id("https://f95zone.to/threads/tame-it-too-v0-13-0-239-manka-games.223966/"),
            Some(223966)
        );
        assert_eq!(id("https://f95zone.to/threads/223966/"), Some(223966));
        assert_eq!(id("https://f95zone.to/threads/223966"), Some(223966));
        assert_eq!(
            id("https://www.f95zone.to/threads/x.1/post-2"),
            Some(1),
            "www en vervolgpad"
        );
        assert_eq!(id("https://otomi-games.com/threads/223966/"), None);
        assert_eq!(id("https://f95zone.to/members/223966/"), None);
        assert_eq!(id("https://f95zone.to/threads/no-id-here/"), None);
        assert_eq!(id("https://f95zone.to/threads/"), None);
        assert_eq!(id("nonsense"), None);
    }

    /// Fetcher with fixed responses per request.
    struct Fake {
        urls: Mutex<Vec<String>>,
        /// Versions that exist; other ids are missing from the response.
        known: HashMap<u64, &'static str>,
        /// A batch with more than one id gives this error.
        batch_error: Option<ScrapeError>,
        /// This id always gives this error.
        id_error: Option<(u64, ScrapeError)>,
    }

    impl Fake {
        fn new(known: &[(u64, &'static str)]) -> Fake {
            Fake {
                urls: Mutex::new(Vec::new()),
                known: known.iter().copied().collect(),
                batch_error: None,
                id_error: None,
            }
        }
        fn ids_of(url: &str) -> Vec<u64> {
            url.split("threads=")
                .nth(1)
                .unwrap()
                .split(',')
                .map(|s| s.parse().unwrap())
                .collect()
        }
    }

    impl Fetcher for Fake {
        fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError> {
            self.get_text_fresh(url, max).map(|t| t.0)
        }
        fn get_text_fresh(&self, url: &str, _max: usize) -> Result<(String, String), ScrapeError> {
            self.urls.lock().unwrap().push(url.to_string());
            let ids = Fake::ids_of(url);
            if ids.len() > 1
                && let Some(e) = &self.batch_error
            {
                return Err(e.clone());
            }
            if let Some((bad, e)) = &self.id_error
                && ids.contains(bad)
            {
                return Err(e.clone());
            }
            let found: Vec<&u64> = ids.iter().filter(|i| self.known.contains_key(i)).collect();
            if ids.len() == 1 && found.is_empty() {
                return Err(ScrapeError::NotFound);
            }
            let msg: Vec<String> = found
                .iter()
                .map(|i| format!("\"{i}\":\"{}\"", self.known[i]))
                .collect();
            Ok((
                format!("{{\"status\":\"ok\",\"msg\":{{{}}}}}", msg.join(",")),
                url.to_string(),
            ))
        }
        fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            Err(ScrapeError::NotFound)
        }
    }

    #[test]
    fn batches_of_100() {
        let ids: Vec<u64> = (1..=250).collect();
        let known: Vec<(u64, &str)> = ids.iter().map(|i| (*i, "v1")).collect();
        let f = Fake::new(&known);
        let out = check_f95(&f, &ids);
        let urls = f.urls.lock().unwrap();
        assert_eq!(urls.len(), 3);
        let sizes: Vec<usize> = urls.iter().map(|u| Fake::ids_of(u).len()).collect();
        assert_eq!(sizes, [100, 100, 50]);
        assert!(urls.iter().all(|u| u.starts_with(CHECKER_URL)));
        assert_eq!(out.len(), 250);
    }

    #[test]
    fn duplicate_ids_are_asked_once() {
        let f = Fake::new(&[(7, "v1")]);
        check_f95(&f, &[7, 7, 7]);
        assert_eq!(Fake::ids_of(&f.urls.lock().unwrap()[0]), [7]);
    }

    #[test]
    fn missing_ids_are_simply_absent() {
        let f = Fake::new(&[(1, "v1"), (2, "v2")]);
        let out = check_f95(&f, &[1, 2, 3]);
        assert_eq!(out.len(), 2);
        assert!(!out.contains_key(&3));
    }

    #[test]
    fn failed_batch_is_retried_per_id() {
        let mut f = Fake::new(&[(1, "v1"), (2, "v2"), (3, "v3")]);
        f.batch_error = Some(ScrapeError::Network("boom".into()));
        let r = check_f95_report(&f, &[1, 2, 3, 4], &mut |_| {});
        assert_eq!(r.versions.len(), 3, "{:?}", r.versions);
        assert!(
            r.errors.is_empty(),
            "een niet-bestaande thread is geen fout"
        );
        assert_eq!(f.urls.lock().unwrap().len(), 1 + 4);
    }

    #[test]
    fn single_id_error_is_reported_but_others_continue() {
        let mut f = Fake::new(&[(1, "v1"), (3, "v3")]);
        f.batch_error = Some(ScrapeError::Network("boom".into()));
        f.id_error = Some((2, ScrapeError::Network("kapot".into())));
        let r = check_f95_report(&f, &[1, 2, 3], &mut |_| {});
        assert_eq!(r.versions.len(), 2);
        assert_eq!(r.errors.len(), 1);
    }

    #[test]
    fn blocked_stops_everything() {
        let mut f = Fake::new(&[(1, "v1")]);
        f.batch_error = Some(ScrapeError::Blocked);
        let ids: Vec<u64> = (1..=150).collect();
        let r = check_f95_report(&f, &ids, &mut |_| {});
        assert!(r.blocked);
        assert!(r.versions.is_empty());
        assert_eq!(r.errors, [tr("scrape.f95_verify", &[])]);
        assert_eq!(f.urls.lock().unwrap().len(), 1);
    }

    #[test]
    fn repeated_failures_stop_the_retries() {
        // A fetcher that always fails: after a few errors in a row, retrying stops.
        struct Down(Mutex<usize>);
        impl Fetcher for Down {
            fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
                *self.0.lock().unwrap() += 1;
                Err(ScrapeError::Network("uit".into()))
            }
            fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
                Err(ScrapeError::NotFound)
            }
        }
        let d = Down(Mutex::new(0));
        let ids: Vec<u64> = (1..=50).collect();
        let r = check_f95_report(&d, &ids, &mut |_| {});
        assert!(r.versions.is_empty());
        assert_eq!(*d.0.lock().unwrap(), 1 + MAX_CONSECUTIVE_FAILS);
        assert_eq!(r.errors.len(), MAX_CONSECUTIVE_FAILS);
    }

    #[test]
    fn router_sends_only_the_checker_to_plain_http() {
        struct Tag(&'static str);
        impl Fetcher for Tag {
            fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
                Ok(self.0.to_string())
            }
            fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
                Err(ScrapeError::NotFound)
            }
        }
        let r = CheckerRouter::new(Arc::new(Tag("http")), Arc::new(Tag("router")));
        let get = |u: &str| r.get_text_fresh(u, 10).unwrap().0;
        assert_eq!(get("https://f95zone.to/sam/checker.php?threads=1"), "http");
        assert_eq!(get("https://f95zone.to/threads/1/"), "router");
        assert_eq!(get("https://otomi-games.com/sam/checker.php"), "router");
    }
}
