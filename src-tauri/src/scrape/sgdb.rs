//! SteamGridDB (image source): logo, hero and (only without a cover) cover via the public
//! API v2 (https://www.steamgriddb.com/api/v2). Built exclusively on the public API docs.
//! Requires its own API key; without a key the source is not in the registry.

use super::fetch::{MAX_PAGE_BYTES, Request};
use super::matching::Local;
use super::normalize::title_key;
use super::{Candidate, Fetcher, MetaSource, Role, ScrapeError, ScrapedMeta, url_on_domain};
use serde_json::Value;
use std::collections::BTreeMap;

const DOMAIN: &str = "steamgriddb.com";
const API: &str = "https://www.steamgriddb.com/api/v2/";
const GAME_URL: &str = "https://www.steamgriddb.com/game/";
const HOSTS: &[&str] = &["cdn2.steamgriddb.com"];
const MAX_QUERIES: usize = 2;

pub struct Sgdb {
    key: String,
}

impl Sgdb {
    pub fn new(key: &str) -> Sgdb {
        Sgdb {
            key: key.trim().to_string(),
        }
    }

    /// An API request with the key as `Authorization` header. That header is in
    /// `secret_headers`: the value never ends up in the cache key or on disk.
    fn request(&self, segments: &[&str], query: &[(&str, &str)]) -> Request {
        let mut url = reqwest::Url::parse(API).expect("vaste URL");
        if let Ok(mut p) = url.path_segments_mut() {
            p.pop_if_empty().extend(segments);
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Request {
            headers: vec![("Authorization".to_string(), format!("Bearer {}", self.key))],
            secret_headers: vec!["authorization".to_string()],
            ..Request::get(url.as_str())
        }
    }

    /// The `data` list of a response.
    fn data(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        f: &dyn Fetcher,
    ) -> Result<Vec<Value>, ScrapeError> {
        let (text, _) = f.send(&self.request(segments, query), MAX_PAGE_BYTES)?;
        let v: Value =
            serde_json::from_str(&text).map_err(|_| ScrapeError::Layout("title".into()))?;
        if v.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(ScrapeError::NotFound);
        }
        v.get("data")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| ScrapeError::Layout("title".into()))
    }

    /// First image of a kind (`grids`, `heroes` or `logos`); `Ok(None)` = none.
    fn first_image(
        &self,
        kind: &str,
        id: &str,
        query: &[(&str, &str)],
        f: &dyn Fetcher,
    ) -> Result<Option<String>, ScrapeError> {
        match self.data(&[kind, "game", id], query, f) {
            Ok(items) => Ok(items
                .iter()
                .find_map(|i| i.get("url").and_then(Value::as_str))
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string)),
            Err(ScrapeError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn fetch_id(&self, id: &str, title: &str, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let grid = self.first_image(
            "grids",
            id,
            &[("dimensions", "600x900"), ("nsfw", "any")],
            f,
        );
        let hero = self.first_image(
            "heroes",
            id,
            &[("dimensions", "1920x620"), ("nsfw", "any")],
            f,
        );
        let logo = self.first_image("logos", id, &[("nsfw", "any")], f);
        // If all three fail, the source is broken (key, network): the error of the first.
        if let (Err(e), Err(_), Err(_)) = (&grid, &hero, &logo) {
            return Err(e.clone());
        }
        let (cover, hero, logo) = (
            grid.ok().flatten(),
            hero.ok().flatten(),
            logo.ok().flatten(),
        );
        if cover.is_none() && hero.is_none() && logo.is_none() {
            return Err(ScrapeError::NotFound);
        }
        let mut external_ids = BTreeMap::new();
        external_ids.insert("sgdb".to_string(), id.to_string());
        Ok(ScrapedMeta {
            site: "sgdb".into(),
            url: format!("{GAME_URL}{id}"),
            title: title.to_string(),
            cover,
            hero,
            logo,
            role: Role::Artwork,
            external_ids,
            ..ScrapedMeta::default()
        })
    }
}

/// A SteamGridDB id: digits only (it ends up in a path).
fn valid_id(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit())
}

fn id_of_url(url: &str) -> Option<String> {
    if !url_on_domain(url, DOMAIN) {
        return None;
    }
    let u = reqwest::Url::parse(url).ok()?;
    let mut seg = u.path_segments()?;
    if seg.next()? != "game" {
        return None;
    }
    let id = seg.next()?;
    valid_id(id).then(|| id.to_string())
}

/// Candidates from the autocomplete response. Only a hit with a normalized equal
/// title gets a `raw_title` and can thus become `Sure`; the rest leaves the matcher in doubt.
fn candidates_of(local: &Local, items: &[Value]) -> Vec<Candidate> {
    let local_key = title_key(local.title);
    let mut out = Vec::new();
    for it in items {
        let id = match it.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.trim().to_string(),
            _ => continue,
        };
        let Some(name) = it
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        if !valid_id(&id) {
            continue;
        }
        let exact = !local_key.is_empty() && title_key(name) == local_key;
        out.push(Candidate {
            site: "sgdb".into(),
            title: name.to_string(),
            url: format!("{GAME_URL}{id}"),
            thumb: None,
            developer: None,
            version: None,
            rj_code: None,
            raw_title: exact.then(|| name.to_string()),
        });
    }
    out
}

impl MetaSource for Sgdb {
    fn id(&self) -> &'static str {
        "sgdb"
    }

    fn role(&self) -> Role {
        Role::of_site("sgdb")
    }

    fn search(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
        let mut last_err: Option<ScrapeError> = None;
        for q in super::worker::queries_for(local.title)
            .iter()
            .take(MAX_QUERIES)
        {
            if q.trim().is_empty() {
                continue;
            }
            match self.data(&["search", "autocomplete", q.trim()], &[], f) {
                Ok(items) => {
                    let found = candidates_of(local, &items);
                    if !found.is_empty() {
                        return Ok(found);
                    }
                }
                Err(ScrapeError::NotFound) => {}
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(Vec::new()),
        }
    }

    /// A known SteamGridDB id (earlier link or from the user): fetch directly.
    fn direct(
        &self,
        local: &Local,
        ext: &BTreeMap<String, String>,
        f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        let id = ext.get("sgdb").filter(|i| valid_id(i))?;
        Some(self.fetch_id(id.trim(), local.title, f))
    }

    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let id = id_of_url(&c.url).ok_or_else(|| ScrapeError::Layout("title".into()))?;
        self.fetch_id(&id, &c.title, f)
    }

    fn owns_url(&self, url: &str) -> bool {
        url_on_domain(url, DOMAIN)
    }

    fn image_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrape::fetch::request_cache_key;
    use crate::scrape::matching::{Confidence, rank};
    use std::sync::Mutex;

    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/sgdb/search.json");
    const GRIDS: &str = include_str!("../../tests/fixtures/scrape/sgdb/grids.json");
    const HEROES: &str = include_str!("../../tests/fixtures/scrape/sgdb/heroes.json");
    const LOGOS: &str = include_str!("../../tests/fixtures/scrape/sgdb/logos.json");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/sgdb/empty.json");

    /// Fake fetcher: answers each request with the next fixed text and remembers the requests.
    struct Scripted {
        replies: Mutex<Vec<Result<String, ScrapeError>>>,
        seen: Mutex<Vec<Request>>,
    }
    impl Scripted {
        fn new(replies: Vec<Result<&str, ScrapeError>>) -> Scripted {
            Scripted {
                replies: Mutex::new(
                    replies
                        .into_iter()
                        .rev()
                        .map(|r| r.map(str::to_string))
                        .collect(),
                ),
                seen: Mutex::new(Vec::new()),
            }
        }
        fn seen(&self) -> Vec<Request> {
            self.seen.lock().unwrap().clone()
        }
    }
    impl Fetcher for Scripted {
        fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
            Err(ScrapeError::NotFound)
        }
        fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            Err(ScrapeError::NotFound)
        }
        fn send(&self, req: &Request, _: usize) -> Result<(String, String), ScrapeError> {
            self.seen.lock().unwrap().push(req.clone());
            self.replies
                .lock()
                .unwrap()
                .pop()
                .unwrap_or(Err(ScrapeError::NotFound))
                .map(|t| (t, req.url.clone()))
        }
    }

    fn local(title: &str) -> Local<'_> {
        Local {
            title,
            ..Local::default()
        }
    }

    #[test]
    fn key_is_a_secret_header_and_never_in_the_cache_key() {
        let s = Sgdb::new("  GEHEIM-SGDB-SLEUTEL ");
        let r = s.request(&["grids", "game", "5002"], &[("nsfw", "any")]);
        assert_eq!(
            r.headers,
            vec![(
                "Authorization".to_string(),
                "Bearer GEHEIM-SGDB-SLEUTEL".to_string()
            )]
        );
        assert!(r.secret_headers.iter().any(|h| h == "authorization"));
        assert!(!request_cache_key(&r).contains("GEHEIM"));
        assert!(!r.url.contains("GEHEIM"));
        // A different key gives the same cache key.
        let r2 = Sgdb::new("ANDERE").request(&["grids", "game", "5002"], &[("nsfw", "any")]);
        assert_eq!(request_cache_key(&r), request_cache_key(&r2));
    }

    #[test]
    fn urls_follow_the_api_docs_and_encode_the_name() {
        let s = Sgdb::new("k");
        assert_eq!(
            s.request(&["search", "autocomplete", "Fate/stay night?"], &[])
                .url,
            "https://www.steamgriddb.com/api/v2/search/autocomplete/Fate%2Fstay%20night%3F"
        );
        assert_eq!(
            s.request(
                &["heroes", "game", "7"],
                &[("dimensions", "1920x620"), ("nsfw", "any")]
            )
            .url,
            "https://www.steamgriddb.com/api/v2/heroes/game/7?dimensions=1920x620&nsfw=any"
        );
    }

    #[test]
    fn exact_title_is_sure_others_are_not() {
        let s = Sgdb::new("k");
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let cands = s.search(&local("Monster Girl Town"), &f).unwrap();
        assert_eq!(cands.len(), 3);
        let ranked = rank(&local("Monster Girl Town"), cands);
        assert_eq!(ranked[0].0.url, "https://www.steamgriddb.com/game/5002");
        assert_eq!(ranked[0].2, Confidence::Sure);
        assert!(ranked[1..].iter().all(|r| r.2 != Confidence::Sure));
        // A different local title: nothing is certain.
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let cands = s.search(&local("Monster Girl"), &f).unwrap();
        assert!(
            rank(&local("Monster Girl"), cands)
                .iter()
                .all(|r| r.2 != Confidence::Sure)
        );
    }

    #[test]
    fn empty_search_is_ok_and_errors_are_reported() {
        let s = Sgdb::new("k");
        let f = Scripted::new(vec![Ok(EMPTY), Ok(EMPTY)]);
        assert_eq!(s.search(&local("Niks"), &f).unwrap(), vec![]);
        let f = Scripted::new(vec![Err(ScrapeError::Blocked), Err(ScrapeError::Blocked)]);
        assert_eq!(s.search(&local("Niks"), &f), Err(ScrapeError::Blocked));
    }

    #[test]
    fn fetch_takes_the_first_image_of_each_kind() {
        let s = Sgdb::new("k");
        let c = candidate();
        let f = Scripted::new(vec![Ok(GRIDS), Ok(HEROES), Ok(LOGOS)]);
        let m = s.fetch(&c, &f).unwrap();
        assert_eq!(m.site, "sgdb");
        assert_eq!(m.role, Role::Artwork);
        assert_eq!(m.url, "https://www.steamgriddb.com/game/5002");
        assert_eq!(
            m.cover.as_deref(),
            Some("https://cdn2.steamgriddb.com/grid/aaa111.png")
        );
        assert_eq!(
            m.hero.as_deref(),
            Some("https://cdn2.steamgriddb.com/hero/ccc333.jpg")
        );
        assert_eq!(
            m.logo.as_deref(),
            Some("https://cdn2.steamgriddb.com/logo/ddd444.png")
        );
        assert_eq!(m.external_ids.get("sgdb").map(String::as_str), Some("5002"));
        assert!(m.screenshots.is_empty() && m.description.is_none() && m.tags.is_empty());
        let urls: Vec<String> = f.seen().into_iter().map(|r| r.url).collect();
        assert_eq!(
            urls,
            vec![
                "https://www.steamgriddb.com/api/v2/grids/game/5002?dimensions=600x900&nsfw=any",
                "https://www.steamgriddb.com/api/v2/heroes/game/5002?dimensions=1920x620&nsfw=any",
                "https://www.steamgriddb.com/api/v2/logos/game/5002?nsfw=any",
            ]
        );
        // Every request carries the key as a secret header.
        assert!(
            f.seen()
                .iter()
                .all(|r| r.secret_headers == vec!["authorization".to_string()])
        );
    }

    #[test]
    fn one_failing_kind_does_not_fail_the_rest() {
        let s = Sgdb::new("k");
        let f = Scripted::new(vec![Err(ScrapeError::Blocked), Ok(HEROES), Ok(EMPTY)]);
        let m = s.fetch(&candidate(), &f).unwrap();
        assert!(m.cover.is_none() && m.logo.is_none() && m.hero.is_some());
        // All broken: the error surfaces; all empty: NotFound.
        let f = Scripted::new(vec![
            Err(ScrapeError::Blocked),
            Err(ScrapeError::Blocked),
            Err(ScrapeError::Blocked),
        ]);
        assert_eq!(s.fetch(&candidate(), &f), Err(ScrapeError::Blocked));
        let f = Scripted::new(vec![Ok(EMPTY), Ok(EMPTY), Ok(EMPTY)]);
        assert_eq!(s.fetch(&candidate(), &f), Err(ScrapeError::NotFound));
    }

    #[test]
    fn known_id_is_fetched_directly_and_bad_ids_are_ignored() {
        let s = Sgdb::new("k");
        let mut ext = BTreeMap::new();
        ext.insert("sgdb".to_string(), "5002".to_string());
        let f = Scripted::new(vec![Ok(GRIDS), Ok(HEROES), Ok(LOGOS)]);
        let m = s
            .direct(&local("Monster Girl Town"), &ext, &f)
            .unwrap()
            .unwrap();
        assert_eq!(m.title, "Monster Girl Town");
        ext.insert("sgdb".to_string(), "../x".to_string());
        assert!(s.direct(&local("x"), &ext, &f).is_none());
        assert!(
            s.direct(&local("x"), &BTreeMap::new(), &f).is_none(),
            "zonder id niets"
        );
    }

    #[test]
    fn urls_and_hosts() {
        let s = Sgdb::new("k");
        assert!(s.owns_url("https://www.steamgriddb.com/game/5002"));
        assert!(!s.owns_url("https://steamgriddb.com.evil.test/game/5002"));
        assert_eq!(s.image_hosts(), ["cdn2.steamgriddb.com"]);
        assert_eq!(s.role(), Role::Artwork);
        let bad = Candidate {
            url: "https://www.steamgriddb.com/game/abc".into(),
            ..candidate()
        };
        let f = Scripted::new(vec![]);
        assert!(s.fetch(&bad, &f).is_err());
        assert!(f.seen().is_empty());
    }

    fn candidate() -> Candidate {
        Candidate {
            site: "sgdb".into(),
            title: "Monster Girl Town".into(),
            url: "https://www.steamgriddb.com/game/5002".into(),
            thumb: None,
            developer: None,
            version: None,
            rj_code: None,
            raw_title: Some("Monster Girl Town".into()),
        }
    }
}
