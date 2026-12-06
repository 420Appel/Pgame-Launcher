//! VNDB (supplementary source): metadata via the official Kana API (`POST https://api.vndb.org/kana/vn`,
//! no token needed for reading). Ported from the MIT plugin Mithnar/PlayniteVndb (see
//! `THIRD_PARTY_LICENSES.md`).

use super::fetch::{Body, MAX_PAGE_BYTES, Request};
use super::matching::Local;
use super::normalize::title_key;
use super::{Candidate, Fetcher, MetaSource, Role, ScrapeError, ScrapedMeta, url_on_domain};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DOMAIN: &str = "vndb.org";
const API: &str = "https://api.vndb.org/kana/vn";
const HOSTS: &[&str] = &["t.vndb.org"];
const FIELDS: &str = "id,title,alttitle,titles.title,titles.lang,aliases,released,description,rating,image.url,image.sexual,image.violence,screenshots.url,screenshots.sexual,tags.name,tags.rating,tags.spoiler,tags.category,developers.name,extlinks.url,extlinks.label";
const MAX_QUERIES: usize = 2;
const MAX_TAGS: usize = 20;
const MIN_TAG_RATING: f64 = 2.0;

pub struct Vndb {
    /// Include tags from the "ero" category (setting `vndbEroTags`).
    ero_tags: bool,
}

impl Vndb {
    pub fn new(ero_tags: bool) -> Vndb {
        Vndb { ero_tags }
    }

    /// One request to the API; returns the `results`.
    fn query(&self, filters: Value, f: &dyn Fetcher) -> Result<Vec<Value>, ScrapeError> {
        let req = Request {
            method: "POST",
            body: Body::Json(json!({"filters": filters, "fields": FIELDS, "results": 10})),
            ..Request::get(API)
        };
        let (text, _) = f.send(&req, MAX_PAGE_BYTES)?;
        let v: Value =
            serde_json::from_str(&text).map_err(|_| ScrapeError::Layout("title".into()))?;
        v.get("results")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| ScrapeError::Layout("title".into()))
    }

    fn fetch_id(&self, id: &str, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let results = self.query(json!(["id", "=", id]), f)?;
        let first = results.first().ok_or(ScrapeError::NotFound)?;
        parse_vn(first, self.ero_tags)
    }
}

/// A VNDB id: `v` and digits (also the place where it ends up in a filter).
fn valid_id(s: &str) -> bool {
    let s = s.trim();
    s.len() <= 12
        && s.strip_prefix('v')
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

fn id_of_url(url: &str) -> Option<String> {
    if !url_on_domain(url, DOMAIN) {
        return None;
    }
    let u = reqwest::Url::parse(url).ok()?;
    let first = u.path_segments()?.next()?;
    valid_id(first).then(|| first.to_string())
}

fn str_of<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Strips BBCode: `[url=..]x[/url]` becomes x, `[spoiler]..[/spoiler]` (also nested) disappears,
/// `[b]`/`[i]`/`[u]`/`[s]`/`[quote]`/`[code]`/`[raw]` keep only their content. Other
/// square brackets (such as `[From ...]`) are plain text.
fn strip_bbcode(s: &str) -> String {
    enum Tag {
        Spoiler(bool),
        Other,
    }
    // Recognizes a known tag at the start of `rest`; returns (number of characters, kind).
    fn tag_at(rest: &[char]) -> Option<(usize, Tag)> {
        let end = rest.iter().position(|&c| c == ']')?;
        let inner: String = rest[1..end].iter().collect();
        if inner.contains('[') {
            return None;
        }
        let closing = inner.starts_with('/');
        let name = inner
            .trim_start_matches('/')
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let tag = match name.as_str() {
            "spoiler" => Tag::Spoiler(!closing),
            "url" | "b" | "i" | "u" | "s" | "quote" | "code" | "raw" => Tag::Other,
            _ => return None,
        };
        Some((end + 1, tag))
    }
    let chars: Vec<char> = s.replace("\r\n", "\n").chars().collect();
    let mut out = String::new();
    let mut spoiler = 0usize;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some((len, tag)) = tag_at(&chars[i..])
        {
            match tag {
                Tag::Spoiler(true) => spoiler += 1,
                Tag::Spoiler(false) => spoiler = spoiler.saturating_sub(1),
                Tag::Other => {}
            }
            i += len;
            continue;
        }
        if spoiler == 0 {
            out.push(chars[i]);
        }
        i += 1;
    }
    out.trim().to_string()
}

/// Only a full date (YYYY-MM-DD); "TBA" or a bare year/month yields nothing.
fn release_of(v: &Value) -> Option<String> {
    let s = str_of(v, "/released")?;
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Some(s.to_string())
}

/// Tags: no spoilers, rating >= 2.0, highest first, at most 20; "ero" only when requested.
fn tags_of(v: &Value, ero: bool) -> Vec<String> {
    let mut found: Vec<(f64, &str)> = Vec::new();
    for t in v
        .get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let rating = t.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
        let spoiler = t.get("spoiler").and_then(Value::as_i64).unwrap_or(2);
        let ero_tag = str_of(t, "/category") == Some("ero");
        if spoiler != 0 || rating < MIN_TAG_RATING || (ero_tag && !ero) {
            continue;
        }
        if let Some(n) = str_of(t, "/name") {
            found.push((rating, n));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<String> = Vec::new();
    for (_, n) in found {
        super::push_unique(&mut out, n.to_string());
        if out.len() == MAX_TAGS {
            break;
        }
    }
    out
}

/// All titles besides the main title: original title, translations (including Japanese), aliases.
fn alt_titles_of(v: &Value, title: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |t: Option<&str>| {
        if let Some(t) = t.filter(|t| *t != title) {
            super::push_unique(&mut out, t.to_string());
        }
    };
    add(str_of(v, "/alttitle"));
    for t in v
        .get("titles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        add(str_of(t, "/title"));
    }
    for a in v
        .get("aliases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        add(a.as_str().map(str::trim).filter(|s| !s.is_empty()));
    }
    out
}

/// Converts one VN object. Only a missing title or id is an error.
fn parse_vn(v: &Value, ero: bool) -> Result<ScrapedMeta, ScrapeError> {
    let title = str_of(v, "/title")
        .ok_or_else(|| ScrapeError::Layout("title".into()))?
        .to_string();
    let id = str_of(v, "/id")
        .filter(|i| valid_id(i))
        .ok_or_else(|| ScrapeError::Layout("title".into()))?
        .to_string();
    let mut screenshots: Vec<String> = Vec::new();
    for s in v
        .get("screenshots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(u) = str_of(s, "/url") {
            super::push_unique(&mut screenshots, u.to_string());
        }
    }
    let rating = v
        .get("rating")
        .and_then(Value::as_f64)
        .map(|r| r.round().clamp(0.0, 100.0) as u8);
    let mut external_ids = BTreeMap::new();
    external_ids.insert("vndb".to_string(), id.clone());
    Ok(ScrapedMeta {
        site: "vndb".into(),
        url: format!("https://{DOMAIN}/{id}"),
        alt_titles: alt_titles_of(v, &title),
        title,
        developer: str_of(v, "/developers/0/name").map(str::to_string),
        description: str_of(v, "/description")
            .map(strip_bbcode)
            .filter(|d| !d.is_empty()),
        tags: tags_of(v, ero),
        cover: str_of(v, "/image/url").map(str::to_string),
        screenshots,
        released: release_of(v),
        role: Role::Supplementary,
        rating,
        external_ids,
        ..ScrapedMeta::default()
    })
}

fn alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Candidates from the search results. Only a hit where a title (main title, original
/// title, translation or alias) is normalized equal to the local title and where a
/// developer equals the local one gets that title along and a `raw_title`: only that one can
/// become `Sure`. All others get no `raw_title`, which puts a brake on the matcher (`Likely`).
fn candidates_of(local: &Local, results: &[Value]) -> Vec<Candidate> {
    let local_key = title_key(local.title);
    let local_dev = local.developer.map(alnum_key).filter(|d| !d.is_empty());
    let mut out = Vec::new();
    for r in results {
        let (Some(id), Some(main)) = (
            str_of(r, "/id").filter(|i| valid_id(i)),
            str_of(r, "/title"),
        ) else {
            continue;
        };
        let devs: Vec<&str> = r
            .get("developers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|d| str_of(d, "/name"))
            .collect();
        let matching_title = if local_key.is_empty() {
            None
        } else {
            std::iter::once(main.to_string())
                .chain(alt_titles_of(r, main))
                .find(|t| title_key(t) == local_key)
        };
        let matching_dev = local_dev
            .as_ref()
            .and_then(|ld| devs.iter().find(|d| alnum_key(d) == *ld));
        let (title, developer, raw_title) = match (matching_title, matching_dev) {
            (Some(t), Some(d)) => (t.clone(), Some(d.to_string()), Some(t)),
            _ => (main.to_string(), devs.first().map(|d| d.to_string()), None),
        };
        out.push(Candidate {
            site: "vndb".into(),
            title,
            url: format!("https://{DOMAIN}/{id}"),
            thumb: str_of(r, "/image/url").map(str::to_string),
            developer,
            version: None,
            rj_code: None,
            raw_title,
        });
    }
    out
}

impl MetaSource for Vndb {
    fn id(&self) -> &'static str {
        "vndb"
    }

    fn role(&self) -> Role {
        Role::of_site("vndb")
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
            match self.query(json!(["search", "=", q]), f) {
                Ok(results) => {
                    let found = candidates_of(local, &results);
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

    /// A known VNDB id is a certain hit (no title guard: the id comes from an earlier
    /// link or from the user).
    fn direct(
        &self,
        _local: &Local,
        ext: &BTreeMap<String, String>,
        f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        let id = ext.get("vndb").filter(|i| valid_id(i))?;
        Some(self.fetch_id(id.trim(), f))
    }

    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let id = id_of_url(&c.url).ok_or_else(|| ScrapeError::Layout("title".into()))?;
        self.fetch_id(&id, f)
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
    use std::sync::Mutex;

    const VN: &str = include_str!("../../tests/fixtures/scrape/vndb/vn.json");
    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/vndb/search.json");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/vndb/empty.json");

    /// Fake fetcher: answers every request with the next fixed text and remembers the requests.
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

    fn first(json: &str) -> Value {
        let v: Value = serde_json::from_str(json).unwrap();
        v["results"][0].clone()
    }

    fn body(r: &Request) -> Value {
        match &r.body {
            Body::Json(v) => v.clone(),
            _ => panic!("geen json"),
        }
    }

    #[test]
    fn parses_the_fields() {
        let m = parse_vn(&first(VN), true).unwrap();
        assert_eq!(m.site, "vndb");
        assert_eq!(m.url, "https://vndb.org/v17");
        assert_eq!(m.title, "Ever17 -the out of infinity-");
        assert_eq!(m.developer.as_deref(), Some("KID"));
        assert_eq!(m.released.as_deref(), Some("2002-08-29"));
        assert_eq!(m.rating, Some(85));
        assert_eq!(
            m.cover.as_deref(),
            Some("https://t.vndb.org/cv/12/79412.jpg")
        );
        assert_eq!(m.screenshots.len(), 10);
        assert!(
            m.screenshots
                .iter()
                .all(|s| s.starts_with("https://t.vndb.org/"))
        );
        assert_eq!(m.role, Role::Supplementary);
        assert!(m.description.unwrap().starts_with("Ever17 is the tale"));
    }

    #[test]
    fn external_id_is_the_vndb_id() {
        let m = parse_vn(&first(VN), true).unwrap();
        assert_eq!(m.external_ids.get("vndb").map(String::as_str), Some("v17"));
        assert_eq!(m.external_ids.len(), 1);
    }

    #[test]
    fn alt_titles_keep_japanese_original_and_aliases() {
        let v = json!({"id":"v1","title":"Fate/stay night","alttitle":"Fate/stay night (原題)",
            "titles":[{"lang":"en","title":"Fate/stay night"},{"lang":"ja","title":"フェイト／ステイナイト"}],
            "aliases":["Fate","フェイト／ステイナイト"]});
        let m = parse_vn(&v, true).unwrap();
        assert_eq!(
            m.alt_titles,
            vec!["Fate/stay night (原題)", "フェイト／ステイナイト", "Fate"]
        );
        // The main title itself is never included.
        let m = parse_vn(&first(VN), true).unwrap();
        assert!(!m.alt_titles.contains(&m.title));
        assert!(m.alt_titles.contains(&"エバー・セブンティーン".to_string()));
        assert!(m.alt_titles.contains(&"时空轮回".to_string()));
    }

    #[test]
    fn tag_filter_spoiler_rating_limit_and_ero() {
        let tag = |n: &str, r: f64, s: i64, c: &str| json!({"name":n,"rating":r,"spoiler":s,"category":c});
        let mut tags = vec![
            tag("Spoilery", 3.0, 1, "cont"),
            tag("Zwak", 1.9, 0, "cont"),
            tag("Rand", 2.0, 0, "cont"),
            tag("Erotisch", 2.9, 0, "ero"),
        ];
        for i in 0..25 {
            tags.push(tag(
                &format!("T{i:02}"),
                2.0 + i as f64 * 0.01 + 0.005,
                0,
                "cont",
            ));
        }
        let v = json!({"id":"v1","title":"X","tags":tags});
        let with = parse_vn(&v, true).unwrap().tags;
        assert_eq!(with.len(), 20);
        assert_eq!(with[0], "Erotisch"); // highest rating first
        assert!(!with.iter().any(|t| t == "Spoilery" || t == "Zwak"));
        let without = parse_vn(&v, false).unwrap().tags;
        assert!(!without.contains(&"Erotisch".to_string()));
        assert_eq!(without.len(), 20);
        // On the real fixture: never a spoiler tag.
        let m = parse_vn(&first(VN), true).unwrap();
        assert!(!m.tags.contains(&"ESP".to_string()));
        assert!(m.tags.contains(&"Mystery".to_string()));
    }

    #[test]
    fn bbcode_is_stripped() {
        assert_eq!(
            strip_bbcode("a [url=http://x.test]link[/url] b"),
            "a link b"
        );
        assert_eq!(strip_bbcode("a [spoiler]geheim[/spoiler] b"), "a  b");
        assert_eq!(
            strip_bbcode("x [spoiler]a [spoiler]b[/spoiler] c[/spoiler] y"),
            "x  y"
        );
        assert_eq!(
            strip_bbcode("[b]vet[/b] [i]schuin[/i] [url]http://z.test[/url]"),
            "vet schuin http://z.test"
        );
        // Plain square brackets stay.
        assert_eq!(
            strip_bbcode("[From [url=http://x.test]Wikipedia[/url]]"),
            "[From Wikipedia]"
        );
        assert_eq!(strip_bbcode("[spoiler]nooit gesloten"), "");
        assert_eq!(strip_bbcode("[bijna"), "[bijna");
        let d = parse_vn(&first(VN), true).unwrap().description.unwrap();
        assert!(d.ends_with("[From Wikipedia]"), "{d}");
        assert!(!d.contains("[url"));
    }

    #[test]
    fn invalid_dates_are_dropped_and_missing_title_is_an_error() {
        let v = json!({"id":"v2","title":"X","released":"TBA"});
        assert_eq!(parse_vn(&v, true).unwrap().released, None);
        let v = json!({"id":"v2","title":"X","released":"2010-05"});
        assert_eq!(parse_vn(&v, true).unwrap().released, None);
        assert!(matches!(
            parse_vn(&json!({"id":"v2"}), true),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn direct_uses_the_id_filter_and_post() {
        let f = Scripted::new(vec![Ok(VN)]);
        let mut ext = BTreeMap::new();
        ext.insert("vndb".to_string(), "v17".to_string());
        let local = Local {
            title: "Iets heel anders",
            ..Local::default()
        };
        let m = Vndb::new(true).direct(&local, &ext, &f).unwrap().unwrap();
        assert_eq!(m.external_ids["vndb"], "v17");
        let seen = f.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].url, API);
        assert!(seen[0].cache);
        let b = body(&seen[0]);
        assert_eq!(b["filters"], json!(["id", "=", "v17"]));
        assert_eq!(b["fields"], FIELDS);
        assert_eq!(b["results"], 10);
    }

    #[test]
    fn direct_ignores_missing_or_malformed_ids() {
        let f = Scripted::new(vec![]);
        let local = Local {
            title: "X",
            ..Local::default()
        };
        let none = BTreeMap::new();
        assert!(Vndb::new(true).direct(&local, &none, &f).is_none());
        let mut bad = BTreeMap::new();
        bad.insert("vndb".to_string(), "17\"]".to_string());
        assert!(Vndb::new(true).direct(&local, &bad, &f).is_none());
        assert!(f.seen().is_empty());
    }

    #[test]
    fn direct_unknown_id_is_not_found() {
        let f = Scripted::new(vec![Ok(EMPTY)]);
        let mut ext = BTreeMap::new();
        ext.insert("vndb".to_string(), "v99999999".to_string());
        let local = Local {
            title: "X",
            ..Local::default()
        };
        assert_eq!(
            Vndb::new(true).direct(&local, &ext, &f).unwrap(),
            Err(ScrapeError::NotFound)
        );
    }

    #[test]
    fn search_posts_the_search_filter_and_lists_candidates() {
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let local = Local {
            title: "Ever17",
            ..Local::default()
        };
        let c = Vndb::new(true).search(&local, &f).unwrap();
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].site, "vndb");
        assert_eq!(c[0].url, "https://vndb.org/v17");
        assert!(
            c[0].thumb
                .as_deref()
                .is_some_and(|t| t.starts_with("https://t.vndb.org/"))
        );
        let b = body(&f.seen()[0]);
        assert_eq!(b["filters"][0], "search");
        assert_eq!(b["filters"][1], "=");
    }

    #[test]
    fn search_without_hits_is_ok_empty() {
        let f = Scripted::new(vec![Ok(EMPTY), Ok(EMPTY)]);
        let local = Local {
            title: "zzqxjkwv",
            ..Local::default()
        };
        assert_eq!(Vndb::new(true).search(&local, &f).unwrap(), vec![]);
    }

    #[test]
    fn sure_needs_title_and_developer() {
        use super::super::matching::{Confidence, rank};
        // Title (alias) and developer match: certain.
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let local = Local {
            title: "Ever 17",
            developer: Some("KID"),
            ..Local::default()
        };
        let c = Vndb::new(true).search(&local, &f).unwrap();
        let ranked = rank(&local, c);
        assert_eq!(ranked[0].0.url, "https://vndb.org/v17");
        assert_eq!(ranked[0].2, Confidence::Sure);
        // Without a known developer never certain.
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let local = Local {
            title: "Ever 17",
            ..Local::default()
        };
        let c = Vndb::new(true).search(&local, &f).unwrap();
        assert!(rank(&local, c).iter().all(|r| r.2 != Confidence::Sure));
        // Different developer: not certain either.
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let local = Local {
            title: "Ever 17",
            developer: Some("Andere Club"),
            ..Local::default()
        };
        let c = Vndb::new(true).search(&local, &f).unwrap();
        assert!(rank(&local, c).iter().all(|r| r.2 != Confidence::Sure));
    }

    #[test]
    fn fetch_takes_the_id_from_the_url() {
        let f = Scripted::new(vec![Ok(VN)]);
        let c = Candidate {
            site: "vndb".into(),
            title: "x".into(),
            url: "https://vndb.org/v17".into(),
            thumb: None,
            developer: None,
            version: None,
            rj_code: None,
            raw_title: None,
        };
        let m = Vndb::new(true).fetch(&c, &f).unwrap();
        assert_eq!(m.external_ids["vndb"], "v17");
        assert_eq!(body(&f.seen()[0])["filters"], json!(["id", "=", "v17"]));
        let bad = Candidate {
            url: "https://vndb.org/u5".into(),
            ..c
        };
        assert!(Vndb::new(true).fetch(&bad, &f).is_err());
    }

    #[test]
    fn ownership_and_role() {
        let s = Vndb::new(true);
        assert!(s.owns_url("https://vndb.org/v17"));
        assert!(!s.owns_url("https://evilvndb.org/v17"));
        assert_eq!(s.role(), Role::Supplementary);
        assert_eq!(s.id(), "vndb");
        assert_eq!(s.image_hosts(), &["t.vndb.org"]);
    }

    #[test]
    fn invalid_json_is_a_layout_error() {
        let f = Scripted::new(vec![Ok("<html>nee</html>")]);
        let mut ext = BTreeMap::new();
        ext.insert("vndb".to_string(), "v1".to_string());
        let local = Local {
            title: "X",
            ..Local::default()
        };
        assert!(matches!(
            Vndb::new(true).direct(&local, &ext, &f).unwrap(),
            Err(ScrapeError::Layout(_))
        ));
    }
}
