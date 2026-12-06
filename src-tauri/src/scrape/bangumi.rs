//! Bangumi (bgm.tv, supplementary source): metadata via the public JSON API (`api.bgm.tv`). A
//! token is optional (only needed for NSFW subjects) and is sent along as a secret
//! `Authorization` header. Ported from the MIT plugin Ivanlon30000/PlayniteBangumiMetadata
//! (see `THIRD_PARTY_LICENSES.md`).

use super::fetch::{MAX_PAGE_BYTES, Request};
use super::matching::Local;
use super::normalize::title_key;
use super::{
    Candidate, Fetcher, MetaSource, Role, ScrapeError, ScrapedMeta, push_unique, url_encode,
    url_on_domain,
};
use serde_json::Value;
use std::collections::BTreeMap;

const API: &str = "https://api.bgm.tv";
const SUBJECT_URL: &str = "https://bgm.tv/subject/";
const DOMAINS: [&str; 2] = ["bgm.tv", "bangumi.tv"];
const HOSTS: &[&str] = &["lain.bgm.tv"];
/// Subject type 4 = game.
const TYPE_GAME: i64 = 4;
const MAX_QUERIES: usize = 2;
const MAX_TAGS: usize = 20;
const MIN_TAG_COUNT: i64 = 3;
/// Search hits whose details we fetch to compare the developer.
const MAX_DETAIL_CHECKS: usize = 2;
const MAX_CANDIDATES: usize = 10;

pub struct Bangumi {
    token: Option<String>,
}

impl Bangumi {
    /// An empty token counts as no token.
    pub fn new(token: Option<String>) -> Bangumi {
        Bangumi {
            token: token
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        }
    }

    /// GET with (if present) the token as secret `Authorization` header: the value
    /// never ends up in the cache key or on disk.
    fn get_json(&self, url: &str, f: &dyn Fetcher) -> Result<Value, ScrapeError> {
        let mut req = Request::get(url);
        if let Some(t) = &self.token {
            req.headers
                .push(("Authorization".to_string(), format!("Bearer {t}")));
            req.secret_headers.push("authorization".to_string());
        }
        let (text, _) = f.send(&req, MAX_PAGE_BYTES)?;
        serde_json::from_str(&text).map_err(|_| ScrapeError::Layout("title".into()))
    }

    fn subject_json(&self, id: u32, f: &dyn Fetcher) -> Result<Value, ScrapeError> {
        let v = self.get_json(&format!("{API}/v0/subjects/{id}"), f)?;
        // An unknown id gives an error object (`title`/`description`) without a name.
        if str_of(&v, "/name").is_none() && str_of(&v, "/name_cn").is_none() {
            return Err(ScrapeError::NotFound);
        }
        if v.get("type")
            .and_then(Value::as_i64)
            .is_some_and(|t| t != TYPE_GAME)
        {
            return Err(ScrapeError::NotFound);
        }
        Ok(v)
    }

    fn fetch_id(&self, id: u32, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        parse_subject(&self.subject_json(id, f)?)
    }

    /// One search query; an empty response (the API reports "404" in the body) is an empty list.
    fn search_list(&self, q: &str, f: &dyn Fetcher) -> Result<Vec<Value>, ScrapeError> {
        let url = format!(
            "{API}/search/subject/{}?type={TYPE_GAME}&responseGroup=medium",
            url_encode(q)
        );
        match self.get_json(&url, f) {
            Ok(v) => Ok(v
                .get("list")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()),
            Err(ScrapeError::NotFound) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}

fn str_of<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// A Bangumi id: ASCII digits only, fits in a `u32`.
fn parse_id(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|&n| n > 0)
}

fn subject_url(id: u32) -> String {
    format!("{SUBJECT_URL}{id}")
}

fn id_of_url(url: &str) -> Option<u32> {
    if !DOMAINS.iter().any(|d| url_on_domain(url, d)) {
        return None;
    }
    let u = reqwest::Url::parse(url).ok()?;
    let mut seg = u.path_segments()?;
    (seg.next()? == "subject").then_some(())?;
    parse_id(seg.next()?)
}

fn alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// All values of an infobox key: the value is a text or a list `[{"v": ..}]`.
fn infobox_values(v: &Value, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for item in v
        .get("infobox")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !str_of(item, "/key").is_some_and(|k| keys.contains(&k)) {
            continue;
        }
        match item.get("value") {
            Some(Value::String(s)) => out.push(s.trim().to_string()),
            Some(Value::Array(a)) => {
                out.extend(a.iter().filter_map(|x| str_of(x, "/v")).map(str::to_string))
            }
            _ => {}
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

/// Developers from the infobox ("开发"): a value such as `Key、VISUAL ARTS` is a list, a
/// suffix `(PC)` with the platform is dropped.
fn developers_of(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for raw in infobox_values(v, &["开发", "開發"]) {
        for part in raw.split(['、', '，']) {
            let name = part.split(['(', '（']).next().unwrap_or("").trim();
            push_unique(&mut out, name.to_string());
        }
    }
    out
}

/// Only a full date (YYYY-MM-DD) counts.
fn date_of(v: &Value) -> Option<String> {
    let s = str_of(v, "/date")?;
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Some(s.to_string())
}

/// Tags with enough votes, most chosen first (the API already returns them that way), at most `MAX_TAGS`.
fn tags_of(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for t in v
        .get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let count = t.get("count").and_then(Value::as_i64).unwrap_or(0);
        if count < MIN_TAG_COUNT {
            continue;
        }
        if let Some(n) = str_of(t, "/name") {
            push_unique(&mut out, n.to_string());
        }
        if out.len() == MAX_TAGS {
            break;
        }
    }
    out
}

/// Converts a subject (`/v0/subjects/{id}`). Only a missing title or id is an error.
fn parse_subject(v: &Value) -> Result<ScrapedMeta, ScrapeError> {
    let name = str_of(v, "/name");
    let name_cn = str_of(v, "/name_cn");
    let title = name
        .or(name_cn)
        .ok_or_else(|| ScrapeError::Layout("title".into()))?
        .to_string();
    let id = v
        .get("id")
        .and_then(Value::as_u64)
        .and_then(|i| u32::try_from(i).ok())
        .filter(|&i| i > 0)
        .ok_or_else(|| ScrapeError::Layout("title".into()))?;
    let mut alt_titles = Vec::new();
    for t in name_cn
        .into_iter()
        .map(str::to_string)
        .chain(infobox_values(v, &["别名", "別名"]))
    {
        if t != title {
            push_unique(&mut alt_titles, t);
        }
    }
    let description = str_of(v, "/summary")
        .map(|s| {
            s.replace("\r\n", "\n")
                .lines()
                .map(str::trim)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|s| !s.is_empty());
    let rating = v
        .pointer("/rating/score")
        .and_then(Value::as_f64)
        .filter(|s| *s > 0.0)
        .map(|s| (s * 10.0).round().clamp(0.0, 100.0) as u8);
    let cover = str_of(v, "/images/large")
        .or_else(|| str_of(v, "/images/common"))
        .map(str::to_string);
    let mut external_ids = BTreeMap::new();
    external_ids.insert("bangumi".to_string(), id.to_string());
    Ok(ScrapedMeta {
        site: "bangumi".into(),
        url: subject_url(id),
        title,
        developer: developers_of(v).into_iter().next(),
        description,
        tags: tags_of(v),
        cover,
        released: date_of(v),
        alt_titles,
        role: Role::Supplementary,
        rating,
        external_ids,
        ..ScrapedMeta::default()
    })
}

impl Bangumi {
    /// Candidates from the search rows. The search query does not know the developer; therefore of
    /// the (at most `MAX_DETAIL_CHECKS`) rows with a normalized equal name
    /// (`name`/`name_cn`) the details are fetched. Only with an equal developer in the
    /// infobox does the candidate get a `raw_title` and can it become `Sure`.
    fn candidates_of(&self, local: &Local, list: &[Value], f: &dyn Fetcher) -> Vec<Candidate> {
        let local_key = title_key(local.title);
        let local_dev = local.developer.map(alnum_key).filter(|d| !d.is_empty());
        let mut checks = 0;
        let mut out = Vec::new();
        for r in list.iter().take(MAX_CANDIDATES) {
            let Some(id) = r
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|i| u32::try_from(i).ok())
            else {
                continue;
            };
            let (name, name_cn) = (str_of(r, "/name"), str_of(r, "/name_cn"));
            let Some(shown) = name.or(name_cn) else {
                continue;
            };
            let matching = if local_key.is_empty() {
                None
            } else {
                [name, name_cn]
                    .into_iter()
                    .flatten()
                    .find(|t| title_key(t) == local_key)
            };
            let mut developer = None;
            let mut raw_title = None;
            if let (Some(t), Some(ld)) = (matching, &local_dev)
                && checks < MAX_DETAIL_CHECKS
            {
                checks += 1;
                // A failed detail request only means: not certain.
                if let Ok(detail) = self.subject_json(id, f) {
                    let devs = developers_of(&detail);
                    if let Some(d) = devs.iter().find(|d| alnum_key(d) == *ld) {
                        developer = Some(d.clone());
                        raw_title = Some(t.to_string());
                    } else {
                        developer = devs.into_iter().next();
                    }
                }
            }
            out.push(Candidate {
                site: "bangumi".into(),
                title: shown.to_string(),
                url: subject_url(id),
                thumb: str_of(r, "/images/common")
                    .or_else(|| str_of(r, "/images/small"))
                    .map(str::to_string),
                developer,
                version: None,
                rj_code: None,
                raw_title,
            });
        }
        out
    }
}

impl MetaSource for Bangumi {
    fn id(&self) -> &'static str {
        "bangumi"
    }

    fn role(&self) -> Role {
        Role::of_site("bangumi")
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
            match self.search_list(q.trim(), f) {
                Ok(list) => {
                    let found = self.candidates_of(local, &list, f);
                    if !found.is_empty() {
                        return Ok(found);
                    }
                }
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(Vec::new()),
        }
    }

    /// A known Bangumi id is a certain hit. Only digits are accepted.
    fn direct(
        &self,
        _local: &Local,
        ext: &BTreeMap<String, String>,
        f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        let id = ext.get("bangumi").and_then(|i| parse_id(i))?;
        Some(self.fetch_id(id, f))
    }

    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let id = id_of_url(&c.url).ok_or_else(|| ScrapeError::Layout("title".into()))?;
        self.fetch_id(id, f)
    }

    fn owns_url(&self, url: &str) -> bool {
        DOMAINS.iter().any(|d| url_on_domain(url, d))
    }

    fn image_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/bangumi/search.json");
    const SUBJECT: &str = include_str!("../../tests/fixtures/scrape/bangumi/subject.json");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/bangumi/search_empty.json");
    const NOT_FOUND: &str = include_str!("../../tests/fixtures/scrape/bangumi/subject_404.json");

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
        fn urls(&self) -> Vec<String> {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.url.clone())
                .collect()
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

    fn subject() -> Value {
        serde_json::from_str(SUBJECT).unwrap()
    }

    #[test]
    fn parses_public_subject_fixture() {
        let m = parse_subject(&subject()).unwrap();
        assert_eq!(m.site, "bangumi");
        assert_eq!(m.title, "CLANNAD");
        assert_eq!(m.url, "https://bgm.tv/subject/13");
        assert_eq!(m.external_ids["bangumi"], "13");
        assert_eq!(m.developer.as_deref(), Some("Key"));
        assert_eq!(m.released.as_deref(), Some("2004-04-28"));
        assert_eq!(m.rating, Some(88));
        assert_eq!(m.role, Role::Supplementary);
        assert!(m.tags.iter().any(|t| t == "Galgame"));
        assert!(m.tags.len() <= MAX_TAGS);
        assert!(m.alt_titles.iter().any(|t| t == "クラナド"));
        assert!(m.description.as_deref().is_some_and(|d| !d.is_empty()));
        let cover = m.cover.unwrap();
        assert!(cover.starts_with("https://lain.bgm.tv/"), "{cover}");
    }

    #[test]
    fn subject_without_title_is_layout_error() {
        assert_eq!(
            parse_subject(&json!({"id": 1})).unwrap_err(),
            ScrapeError::Layout("title".into())
        );
    }

    #[test]
    fn not_found_body_is_not_found() {
        let f = Scripted::new(vec![Ok(NOT_FOUND)]);
        assert_eq!(
            Bangumi::new(None).fetch_id(99999999, &f).unwrap_err(),
            ScrapeError::NotFound
        );
    }

    #[test]
    fn non_game_subject_is_rejected() {
        let mut v = subject();
        v["type"] = json!(2);
        let f = Scripted::new(vec![Ok(&v.to_string())]);
        assert_eq!(
            Bangumi::new(None).fetch_id(13, &f).unwrap_err(),
            ScrapeError::NotFound
        );
    }

    #[test]
    fn search_url_and_empty_result() {
        let f = Scripted::new(vec![Ok(EMPTY), Ok(EMPTY)]);
        let local = Local {
            title: "Zzz Qq",
            ..Local::default()
        };
        assert_eq!(Bangumi::new(None).search(&local, &f), Ok(vec![]));
        assert_eq!(
            f.urls()[0],
            "https://api.bgm.tv/search/subject/zzz%20qq?type=4&responseGroup=medium"
        );
    }

    #[test]
    fn search_without_developer_is_never_sure() {
        let f = Scripted::new(vec![Ok(SEARCH), Ok(SUBJECT)]);
        let local = Local {
            title: "CLANNAD",
            ..Local::default()
        };
        let c = Bangumi::new(None).search(&local, &f).unwrap();
        assert!(c.len() > 3);
        assert!(c.iter().all(|c| c.raw_title.is_none()));
        assert_eq!(f.urls().len(), 1, "zonder ontwikkelaar geen detailvragen");
        assert!(c.iter().all(|c| c.site == "bangumi"));
        assert!(c.iter().any(|c| c.url == "https://bgm.tv/subject/13"));
    }

    #[test]
    fn exact_title_plus_infobox_developer_is_sure() {
        let f = Scripted::new(vec![Ok(SEARCH), Ok(SUBJECT)]);
        let local = Local {
            title: "Clannad",
            developer: Some("key"),
            ..Local::default()
        };
        let c = Bangumi::new(None).search(&local, &f).unwrap();
        let sure: Vec<_> = c.iter().filter(|c| c.raw_title.is_some()).collect();
        assert_eq!(sure.len(), 1);
        assert_eq!(sure[0].url, "https://bgm.tv/subject/13");
        assert_eq!(sure[0].developer.as_deref(), Some("Key"));
        assert!(f.urls()[1].ends_with("/v0/subjects/13"));
    }

    #[test]
    fn other_developer_is_not_sure() {
        let f = Scripted::new(vec![Ok(SEARCH), Ok(SUBJECT)]);
        let local = Local {
            title: "Clannad",
            developer: Some("Andere Studio"),
            ..Local::default()
        };
        let c = Bangumi::new(None).search(&local, &f).unwrap();
        assert!(c.iter().all(|c| c.raw_title.is_none()));
    }

    #[test]
    fn direct_works_without_token_and_sends_no_authorization() {
        let f = Scripted::new(vec![Ok(SUBJECT)]);
        let ext = BTreeMap::from([("bangumi".to_string(), "13".to_string())]);
        let m = Bangumi::new(None)
            .direct(&Local::default(), &ext, &f)
            .unwrap()
            .unwrap();
        assert_eq!(m.title, "CLANNAD");
        assert_eq!(f.urls(), ["https://api.bgm.tv/v0/subjects/13"]);
        let seen = f.seen.lock().unwrap();
        assert!(seen[0].headers.is_empty() && seen[0].secret_headers.is_empty());
    }

    #[test]
    fn token_goes_in_secret_authorization_header() {
        let f = Scripted::new(vec![Ok(SUBJECT)]);
        let ext = BTreeMap::from([("bangumi".to_string(), "13".to_string())]);
        Bangumi::new(Some(" tok ".into()))
            .direct(&Local::default(), &ext, &f)
            .unwrap()
            .unwrap();
        let seen = f.seen.lock().unwrap();
        assert_eq!(
            seen[0].headers,
            [("Authorization".to_string(), "Bearer tok".to_string())]
        );
        assert!(seen[0].secret_headers.iter().any(|h| h == "authorization"));
        // An empty token counts as no token.
        assert!(Bangumi::new(Some("  ".into())).token.is_none());
    }

    #[test]
    fn direct_rejects_non_numeric_ids() {
        let f = Scripted::new(vec![]);
        for bad in ["", "13/../x", "1e3", "-1", "9999999999999"] {
            let ext = BTreeMap::from([("bangumi".to_string(), bad.to_string())]);
            assert!(
                Bangumi::new(None)
                    .direct(&Local::default(), &ext, &f)
                    .is_none(),
                "{bad}"
            );
        }
        assert!(f.urls().is_empty());
    }

    #[test]
    fn url_helpers() {
        let b = Bangumi::new(None);
        assert!(b.owns_url("https://bgm.tv/subject/13"));
        assert!(b.owns_url("https://bangumi.tv/subject/13"));
        assert!(!b.owns_url("https://evilbgm.tv/subject/13"));
        assert_eq!(id_of_url("https://bgm.tv/subject/13"), Some(13));
        assert_eq!(id_of_url("https://bgm.tv/subject/abc"), None);
        assert_eq!(id_of_url("https://example.com/subject/13"), None);
        assert_eq!(b.image_hosts(), ["lain.bgm.tv"]);
    }
}
