//! FANZA (DMM, supplementary source): HTML scraping of `dlsoft.dmm.co.jp` (PC games) and
//! `www.dmm.co.jp/dc/doujin` (doujin games). Ported from the MIT plugin
//! yuuta0331/FanzaMetadata (see `THIRD_PARTY_LICENSES.md`).
//!
//! Outside Japan DMM redirects anonymous visitors to the login page (`accounts.dmm.co.jp`)
//! or shows an age/region page: here that is `ScrapeError::Blocked`. The source is
//! OFF by default.

use super::fetch::{MAX_PAGE_BYTES, Request};
use super::matching::Local;
use super::normalize::title_key;
use super::{
    Candidate, Fetcher, MetaSource, Role, ScrapeError, ScrapedMeta, absolute, host_of, push_unique,
    sel, text_of, url_encode,
};
use scraper::{ElementRef, Html, Node};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const PC_HOST: &str = "dlsoft.dmm.co.jp";
const DOUJIN_HOST: &str = "www.dmm.co.jp";
const HOSTS: &[&str] = &["pics.dmm.co.jp", "doujin-assets.dmm.co.jp"];
const LOCALE: &str = "locale=ja-JP";
const MAX_QUERIES: usize = 2;
const MAX_RESULTS: usize = 30;
const MAX_TAGS: usize = 25;
const MAX_CID: usize = 40;
/// Genres that do not describe content but store actions (from the plugin).
const EXCLUDE_GENRES: [&str; 12] = [
    "キャンペーン",
    "ブラウザ対応",
    "Windows",
    "%OFF",
    "ポイント還元",
    "アワード",
    "デモ・体験版",
    "セール",
    "販売",
    "商品",
    "新作",
    "成人向け",
];
const DATE_LABELS: [&str; 4] = ["配信開始日", "発売日", "販売開始日", "配信日"];
/// Markers in a page that point to a login, age or region page.
const BLOCK_MARKERS: [&str; 3] = ["name=\"loginForm\"", "お住まいの地域", "/age_check/"];

/// Process-wide: FANZA reported a block (login page, age or region page). The registry
/// creates a new `Fanza` per call, so the state must not live in the instance: otherwise
/// every game costs a wasted request. After that the source does nothing more (unusable sources
/// are simply skipped) until the setting changes or the Test button is used.
static FANZA_BLOCKED: AtomicBool = AtomicBool::new(false);

/// Has FANZA reported a block in this process?
pub fn is_blocked() -> bool {
    FANZA_BLOCKED.load(Ordering::Relaxed)
}

/// Clears the remembered block (setting changed): the next round tries again.
pub fn reset_blocked() {
    FANZA_BLOCKED.store(false, Ordering::Relaxed);
}

pub struct Fanza {
    /// Points to `FANZA_BLOCKED`; tests give each instance its own flag.
    blocked: &'static AtomicBool,
}

impl Fanza {
    pub fn new() -> Fanza {
        Fanza {
            blocked: &FANZA_BLOCKED,
        }
    }

    /// For tests: an instance with its own (fresh) flag.
    #[cfg(test)]
    pub(crate) fn isolated() -> Fanza {
        Fanza {
            blocked: Box::leak(Box::new(AtomicBool::new(false))),
        }
    }

    fn is_dead(&self) -> bool {
        self.blocked.load(Ordering::Relaxed)
    }
}

impl Default for Fanza {
    fn default() -> Self {
        Fanza::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cat {
    Pc,
    Doujin,
}

impl Cat {
    /// Doujin ids start with `d_`; everything else is a PC game.
    fn of_cid(cid: &str) -> Cat {
        if cid.starts_with("d_") {
            Cat::Doujin
        } else {
            Cat::Pc
        }
    }

    fn host(self) -> &'static str {
        match self {
            Cat::Pc => PC_HOST,
            Cat::Doujin => DOUJIN_HOST,
        }
    }

    /// Age cookies per site (like the plugin).
    fn cookies(self) -> Vec<(String, String)> {
        let mut c = vec![("age_check_done".to_string(), "1".to_string())];
        if self == Cat::Doujin {
            c.push(("dc_doujin_age_check_done".to_string(), "1".to_string()));
        }
        c
    }

    fn search_url(self, q: &str) -> String {
        let q = url_encode(q);
        match self {
            Cat::Pc => format!(
                "https://{PC_HOST}/search/?service=pcgame&floor=digital_pcgame&searchstr={q}"
            ),
            Cat::Doujin => format!(
                "https://{DOUJIN_HOST}/dc/doujin/-/search/=/searchstr={q}/n1=AgReSwMKX1VZCFQCloTHi8SF/"
            ),
        }
    }

    fn product_url(self, cid: &str) -> String {
        match self {
            Cat::Pc => format!("https://{PC_HOST}/detail/{cid}/"),
            Cat::Doujin => format!("https://{DOUJIN_HOST}/dc/doujin/-/detail/=/cid={cid}/"),
        }
    }
}

/// A FANZA id (cid): lowercase letters, digits, `_` and `-`.
fn valid_cid(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_CID
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// (category, cid) from a product link or URL on one of the two FANZA hosts.
fn cid_of_url(url: &str) -> Option<(Cat, String)> {
    let u = reqwest::Url::parse(url).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    let cat = match u.host_str()?.to_lowercase().as_str() {
        PC_HOST => Cat::Pc,
        DOUJIN_HOST => Cat::Doujin,
        _ => return None,
    };
    let cid = match cat {
        Cat::Pc => {
            let mut seg = u.path_segments()?;
            (seg.next()? == "detail").then_some(())?;
            seg.next()?.to_string()
        }
        Cat::Doujin => u
            .path()
            .split('/')
            .find_map(|s| s.strip_prefix("cid="))?
            .to_string(),
    };
    valid_cid(&cid).then_some((cat, cid))
}

/// `Blocked` on a redirect to the login page, an age page or a region page.
fn check_page(html: &str, final_url: &str) -> Result<(), ScrapeError> {
    if host_of(final_url).is_some_and(|h| h == "accounts.dmm.co.jp") {
        return Err(ScrapeError::Blocked);
    }
    if BLOCK_MARKERS.iter().any(|m| html.contains(m)) {
        return Err(ScrapeError::Blocked);
    }
    Ok(())
}

fn alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Text of an element with `<br>` as line break (the plugin uses the raw HTML).
fn text_with_breaks(el: ElementRef) -> String {
    let mut s = String::new();
    for n in el.descendants() {
        match n.value() {
            Node::Text(t) => s.push_str(t),
            Node::Element(e) if e.name() == "br" => s.push('\n'),
            _ => {}
        }
    }
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Candidates from a search page. Only a row with a normalized equal title and an equal brand
/// (= developer) gets a `raw_title` and can thus become `Sure`.
fn parse_search(local: &Local, html: &str, cat: Cat) -> Vec<Candidate> {
    let doc = Html::parse_document(html);
    let local_key = title_key(local.title);
    let local_dev = local.developer.map(alnum_key).filter(|d| !d.is_empty());
    let base = format!("https://{}/", cat.host());
    let (item, title_sel, link_sel, brand_sel) = match cat {
        Cat::Pc => (
            "li.component-legacy-productTile__item",
            "span.component-legacy-productTile__title",
            "a.component-legacy-productTile__detailLink",
            "div.component-legacy-productTile__relatedInfo a[href*='/list/article=maker']",
        ),
        Cat::Doujin => (
            "li.productList__item",
            ".tileListTtl__txt a",
            ".tileListTtl__txt a",
            "div.tileListTtl__txt--author a",
        ),
    };
    let (title_sel, link_sel, brand_sel) = (sel(title_sel), sel(link_sel), sel(brand_sel));
    let mut out = Vec::new();
    for li in doc.select(&sel(item)) {
        let title = li
            .select(&title_sel)
            .next()
            .map(text_of)
            .unwrap_or_default();
        let href = li
            .select(&link_sel)
            .next()
            .and_then(|a| a.value().attr("href"))
            .and_then(|h| absolute(&base, h));
        let Some((cat_of_link, cid)) = href.as_deref().and_then(cid_of_url) else {
            continue;
        };
        if title.is_empty() || cat_of_link != cat {
            continue;
        }
        let brand = li
            .select(&brand_sel)
            .next()
            .map(text_of)
            .filter(|b| !b.is_empty());
        let title_match = !local_key.is_empty() && title_key(&title) == local_key;
        let dev_match = matches!((&local_dev, &brand), (Some(ld), Some(b)) if alnum_key(b) == *ld);
        out.push(Candidate {
            site: "fanza".into(),
            raw_title: (title_match && dev_match).then(|| title.clone()),
            title,
            url: cat.product_url(&cid),
            thumb: None,
            developer: brand,
            version: None,
            rj_code: None,
        });
        if out.len() >= MAX_RESULTS {
            break;
        }
    }
    out
}

/// Title of the h1 without the `span` children (labels such as "新作").
fn title_of(h1: ElementRef) -> String {
    let mut parts = Vec::new();
    for c in h1.children() {
        match c.value() {
            Node::Text(t) => parts.push(t.to_string()),
            Node::Element(e) if e.name() != "span" => {
                if let Some(el) = ElementRef::wrap(c) {
                    parts.push(text_of(el));
                }
            }
            _ => {}
        }
    }
    parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `2021/03/05 10:00` -> `2021-03-05`.
fn date_of(s: &str) -> Option<String> {
    let first = s.split_whitespace().next()?;
    let d = chrono::NaiveDate::parse_from_str(first, "%Y/%m/%d").ok()?;
    Some(d.format("%Y-%m-%d").to_string())
}

/// Rating 0-100: PC = number of full stars (out of 5), doujin = class `...review45` (4.5).
fn rating_of(doc: &Html, cat: Cat) -> Option<u8> {
    match cat {
        Cat::Pc => {
            let n = doc
                .select(&sel(
                    "div.reviewStars span.reviewStars__star svg path[fill='#FFAA47']",
                ))
                .count();
            (n > 0).then(|| (n.min(5) * 20) as u8)
        }
        Cat::Doujin => {
            let span = doc.select(&sel("div.userReview__item a span")).next()?;
            let n: u32 = span
                .value()
                .classes()
                .filter_map(|c| c.strip_prefix("u-common__ico--review"))
                .find_map(|d| d.parse().ok())?;
            (n > 0).then(|| (n * 2).min(100) as u8)
        }
    }
}

fn images_of(doc: &Html, cat: Cat, base: &str) -> Vec<String> {
    let (selectors, host): (&[&str], &str) = match cat {
        Cat::Pc => (&[".slider-area img"], "pics.dmm.co.jp"),
        Cat::Doujin => (
            &[
                "img[src*='doujin-assets.dmm.co.jp'][src*='pr.jpg']",
                "a.fn-colorbox img",
            ],
            "doujin-assets.dmm.co.jp",
        ),
    };
    let mut out = Vec::new();
    for s in selectors {
        for img in doc.select(&sel(s)) {
            let Some(u) = img.value().attr("src").and_then(|s| absolute(base, s)) else {
                continue;
            };
            if host_of(&u).as_deref() == Some(host) {
                push_unique(&mut out, u);
            }
        }
    }
    out
}

/// Converts a product page. Only a missing title or id is an error.
fn parse_product(html: &str, url: &str) -> Result<ScrapedMeta, ScrapeError> {
    check_page(html, url)?;
    let (cat, cid) = cid_of_url(url).ok_or_else(|| ScrapeError::Layout("title".into()))?;
    let doc = Html::parse_document(html);
    let h1 = if cat == Cat::Doujin {
        "h1.productTitle__txt"
    } else {
        "h1.productTitle__headline"
    };
    let title = doc
        .select(&sel(h1))
        .next()
        .map(title_of)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ScrapeError::Layout("title".into()))?;
    let brand_sel = if cat == Cat::Doujin {
        ".circleName__txt"
    } else {
        ".component-textLink[title*='ブランド']"
    };
    let developer = doc
        .select(&sel(brand_sel))
        .next()
        .map(text_of)
        .filter(|b| !b.is_empty());
    let desc_sel = if cat == Cat::Doujin {
        "p.summary__txt"
    } else {
        "p.text-overflow"
    };
    let description = doc
        .select(&sel(desc_sel))
        .next()
        .map(text_with_breaks)
        .filter(|d| !d.is_empty());
    let (row, left, right) = if cat == Cat::Doujin {
        (
            "div.m-productInformation div.productInformation__item",
            "dt.informationList__ttl",
            "dd.informationList__txt, dd.informationList__item",
        )
    } else {
        (
            ".contentsDetailBottom__tableRow",
            ".contentsDetailBottom__tableDataLeft",
            ".contentsDetailBottom__tableDataRight",
        )
    };
    let (left, right, link) = (sel(left), sel(right), sel("a"));
    let (mut released, mut series, mut genres) = (None, None, Vec::new());
    for r in doc.select(&sel(row)) {
        let (Some(h), Some(d)) = (r.select(&left).next().map(text_of), r.select(&right).next())
        else {
            continue;
        };
        if DATE_LABELS.iter().any(|l| h.contains(l)) {
            released = date_of(&text_of(d));
        } else if h.contains("シリーズ") {
            series = d
                .select(&link)
                .next()
                .map(text_of)
                .filter(|s| !s.is_empty());
        } else if h.contains("ジャンル") {
            genres = d
                .select(&link)
                .map(text_of)
                .filter(|g| !g.is_empty() && !EXCLUDE_GENRES.iter().any(|k| g.contains(k)))
                .collect();
        }
    }
    let mut tags = Vec::new();
    for g in genres.into_iter().chain(series) {
        push_unique(&mut tags, g);
    }
    tags.truncate(MAX_TAGS);
    let mut images = images_of(&doc, cat, &format!("https://{}/", cat.host())).into_iter();
    let cover = images.next();
    let mut external_ids = BTreeMap::new();
    external_ids.insert("fanza".to_string(), cid.clone());
    Ok(ScrapedMeta {
        site: "fanza".into(),
        url: cat.product_url(&cid),
        title,
        developer,
        description,
        tags,
        cover,
        screenshots: images.collect(),
        released,
        role: Role::Supplementary,
        rating: rating_of(&doc, cat),
        external_ids,
        ..ScrapedMeta::default()
    })
}

impl Fanza {
    fn get(&self, url: &str, cat: Cat, f: &dyn Fetcher) -> Result<(String, String), ScrapeError> {
        let req = Request {
            cookies: cat.cookies(),
            ..Request::get(url)
        };
        let r = f
            .send(&req, MAX_PAGE_BYTES)
            .and_then(|(html, final_url)| check_page(&html, &final_url).map(|_| (html, final_url)));
        if r == Err(ScrapeError::Blocked) {
            self.blocked.store(true, Ordering::Relaxed);
        }
        r
    }

    fn fetch_cid(&self, cat: Cat, cid: &str, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        if self.is_dead() {
            return Err(ScrapeError::NotFound);
        }
        let url = format!("{}?{LOCALE}", cat.product_url(cid));
        let (html, final_url) = self.get(&url, cat, f)?;
        // The final url must still be a FANZA product page.
        let canonical = cat.product_url(cid);
        let page_url = if cid_of_url(&final_url).is_some() {
            final_url.as_str()
        } else {
            canonical.as_str()
        };
        parse_product(&html, page_url)
    }

    fn search_inner(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
        let mut last_err: Option<ScrapeError> = None;
        for q in super::worker::queries_for(local.title)
            .iter()
            .take(MAX_QUERIES)
        {
            if q.trim().is_empty() {
                continue;
            }
            let mut found = Vec::new();
            for cat in [Cat::Pc, Cat::Doujin] {
                let url = cat.search_url(q.trim());
                let url = if cat == Cat::Pc {
                    format!("{url}&{LOCALE}")
                } else {
                    format!("{url}?{LOCALE}")
                };
                match self.get(&url, cat, f) {
                    Ok((html, _)) => found.extend(parse_search(local, &html, cat)),
                    // There is no point in repeating a block.
                    Err(ScrapeError::Blocked) => return Err(ScrapeError::Blocked),
                    Err(ScrapeError::NotFound) => {}
                    Err(e) => last_err = Some(e),
                }
            }
            if !found.is_empty() {
                found.truncate(MAX_RESULTS);
                return Ok(found);
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(Vec::new()),
        }
    }
}

impl MetaSource for Fanza {
    fn id(&self) -> &'static str {
        "fanza"
    }

    fn role(&self) -> Role {
        Role::of_site("fanza")
    }

    /// Silent after a block: no request and no error (the UI reports it once).
    fn search(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
        if self.is_dead() {
            return Ok(Vec::new());
        }
        match self.search_inner(local, f) {
            Err(ScrapeError::Blocked) => Ok(Vec::new()),
            r => r,
        }
    }

    /// A known FANZA id (cid) is a certain hit.
    fn direct(
        &self,
        _local: &Local,
        ext: &BTreeMap<String, String>,
        f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        let cid = ext
            .get("fanza")
            .map(|c| c.trim())
            .filter(|c| valid_cid(c))?;
        if self.is_dead() {
            return None;
        }
        Some(self.fetch_cid(Cat::of_cid(cid), cid, f))
    }

    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let (cat, cid) = cid_of_url(&c.url).ok_or_else(|| ScrapeError::Layout("title".into()))?;
        self.fetch_cid(cat, &cid, f)
    }

    fn owns_url(&self, url: &str) -> bool {
        cid_of_url(url).is_some()
    }

    fn image_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }

    /// Like the default test, but a block gets the explanation about region and logging in.
    /// The Test button is a new attempt: the remembered block is cleared first.
    fn test(&self, f: &dyn Fetcher) -> Result<(), ScrapeError> {
        self.blocked.store(false, Ordering::Relaxed);
        let local = Local {
            title: "test",
            ..Local::default()
        };
        match self.search_inner(&local, f) {
            Ok(_) | Err(ScrapeError::NotFound) => Ok(()),
            Err(ScrapeError::Blocked) => Err(ScrapeError::Network(crate::i18n::tr(
                "scrape.fanza_blocked",
                &[],
            ))),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // The page fixtures are SYNTHETIC (FANZA redirects from the Netherlands to the
    // login page, see FINDINGS.md); only `blocked.html` is a real recording. The tests on
    // the synthetic pages are therefore `ignore`d; run them with `cargo test -- --ignored`.
    const IGNORE: &str = "FANZA geo-blocked from NL";
    const PC_SEARCH: &str = include_str!("../../tests/fixtures/scrape/fanza/pc_search.html");
    const DJ_SEARCH: &str = include_str!("../../tests/fixtures/scrape/fanza/doujin_search.html");
    const PC_PRODUCT: &str = include_str!("../../tests/fixtures/scrape/fanza/pc_product.html");
    const DJ_PRODUCT: &str = include_str!("../../tests/fixtures/scrape/fanza/doujin_product.html");
    const BLOCKED: &str = include_str!("../../tests/fixtures/scrape/fanza/blocked.html");

    struct Scripted {
        /// (text, final url; empty = the requested url)
        replies: Mutex<Vec<Result<(String, String), ScrapeError>>>,
        seen: Mutex<Vec<Request>>,
    }
    impl Scripted {
        fn new(replies: Vec<Result<(&str, &str), ScrapeError>>) -> Scripted {
            Scripted {
                replies: Mutex::new(
                    replies
                        .into_iter()
                        .rev()
                        .map(|r| r.map(|(t, u)| (t.to_string(), u.to_string())))
                        .collect(),
                ),
                seen: Mutex::new(Vec::new()),
            }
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
                .map(|(t, u)| (t, if u.is_empty() { req.url.clone() } else { u }))
        }
    }

    const LOGIN: &str = "https://accounts.dmm.co.jp/service/login/password";

    #[test]
    fn recorded_login_redirect_is_blocked() {
        // Real recording: this is what FANZA looks like from the Netherlands.
        let f = Scripted::new(vec![Ok((BLOCKED, LOGIN))]);
        let local = Local {
            title: "Clannad",
            ..Local::default()
        };
        assert_eq!(
            Fanza::isolated().search_inner(&local, &f),
            Err(ScrapeError::Blocked)
        );
        assert_eq!(f.seen.lock().unwrap().len(), 1, "niet blijven proberen");
    }

    #[test]
    fn blocked_page_is_detected_without_the_redirect_url() {
        assert_eq!(
            check_page(BLOCKED, "https://www.dmm.co.jp/x"),
            Err(ScrapeError::Blocked)
        );
        assert_eq!(
            check_page("<html>ok</html>", "https://www.dmm.co.jp/x"),
            Ok(())
        );
    }

    #[test]
    fn fetch_of_blocked_page_is_blocked_and_test_explains() {
        let f = Scripted::new(vec![Ok((BLOCKED, LOGIN))]);
        assert_eq!(
            Fanza::isolated().fetch_cid(Cat::Pc, "sample_0001", &f),
            Err(ScrapeError::Blocked)
        );
        let f = Scripted::new(vec![Ok((BLOCKED, LOGIN))]);
        let msg = Fanza::isolated().test(&f).unwrap_err().to_string();
        assert!(
            msg.contains(&crate::i18n::tr("scrape.fanza_blocked", &[])),
            "{msg}"
        );
    }

    #[test]
    fn search_urls_and_cookies() {
        let f = Scripted::new(vec![Ok(("<html></html>", "")), Ok(("<html></html>", ""))]);
        let local = Local {
            title: "ab cd",
            ..Local::default()
        };
        assert_eq!(Fanza::isolated().search(&local, &f), Ok(vec![]));
        let seen = f.seen.lock().unwrap();
        assert_eq!(
            seen[0].url,
            "https://dlsoft.dmm.co.jp/search/?service=pcgame&floor=digital_pcgame&searchstr=ab%20cd&locale=ja-JP"
        );
        assert_eq!(seen[0].cookies, [("age_check_done".into(), "1".into())]);
        assert_eq!(
            seen[1].url,
            "https://www.dmm.co.jp/dc/doujin/-/search/=/searchstr=ab%20cd/n1=AgReSwMKX1VZCFQCloTHi8SF/?locale=ja-JP"
        );
        assert_eq!(
            seen[1].cookies,
            [
                ("age_check_done".into(), "1".into()),
                ("dc_doujin_age_check_done".into(), "1".into())
            ]
        );
    }

    #[test]
    fn cid_and_url_helpers() {
        assert_eq!(
            cid_of_url("https://dlsoft.dmm.co.jp/detail/sample_0001/?x=1"),
            Some((Cat::Pc, "sample_0001".into()))
        );
        assert_eq!(
            cid_of_url("https://www.dmm.co.jp/dc/doujin/-/detail/=/cid=d_000001/"),
            Some((Cat::Doujin, "d_000001".into()))
        );
        assert_eq!(cid_of_url("https://evil.example/detail/abc/"), None);
        assert_eq!(cid_of_url("http://dlsoft.dmm.co.jp/detail/abc/"), None);
        assert_eq!(cid_of_url("https://dlsoft.dmm.co.jp/detail/A%2F/"), None);
        assert!(Fanza::new().owns_url("https://dlsoft.dmm.co.jp/detail/x1/"));
        assert!(!Fanza::new().owns_url("https://accounts.dmm.co.jp/detail/x1/"));
        assert_eq!(
            Fanza::new().image_hosts(),
            ["pics.dmm.co.jp", "doujin-assets.dmm.co.jp"]
        );
        assert_eq!(Cat::of_cid("d_123"), Cat::Doujin);
        assert_eq!(Cat::of_cid("gcd0001"), Cat::Pc);
    }

    #[test]
    fn direct_rejects_invalid_ids() {
        let f = Scripted::new(vec![]);
        for bad in ["", "A/B", "x?y", "../x", "UPPER"] {
            let ext = BTreeMap::from([("fanza".to_string(), bad.to_string())]);
            assert!(
                Fanza::isolated()
                    .direct(&Local::default(), &ext, &f)
                    .is_none(),
                "{bad}"
            );
        }
        assert!(f.seen.lock().unwrap().is_empty());
    }

    #[test]
    #[ignore = "FANZA geo-blocked from NL"]
    fn pc_search_fixture() {
        let _ = IGNORE;
        let local = Local {
            title: "Testspel Een",
            developer: Some("test brand"),
            ..Local::default()
        };
        let c = parse_search(&local, PC_SEARCH, Cat::Pc);
        assert_eq!(c.len(), 2, "rij zonder link valt weg");
        assert_eq!(c[0].url, "https://dlsoft.dmm.co.jp/detail/sample_0001/");
        assert_eq!(c[0].developer.as_deref(), Some("Test Brand"));
        assert!(c[0].raw_title.is_some(), "titel + merk gelijk = Sure");
        assert!(c[1].raw_title.is_none());
        let other = Local {
            title: "Testspel Een",
            developer: Some("Ander"),
            ..Local::default()
        };
        assert!(
            parse_search(&other, PC_SEARCH, Cat::Pc)[0]
                .raw_title
                .is_none()
        );
    }

    #[test]
    #[ignore = "FANZA geo-blocked from NL"]
    fn doujin_search_fixture() {
        let local = Local {
            title: "Doujinspel Een",
            developer: Some("Circle Een"),
            ..Local::default()
        };
        let c = parse_search(&local, DJ_SEARCH, Cat::Doujin);
        assert_eq!(c.len(), 2);
        assert_eq!(
            c[0].url,
            "https://www.dmm.co.jp/dc/doujin/-/detail/=/cid=d_000001/"
        );
        assert!(c[0].raw_title.is_some());
        assert_eq!(c[1].developer, None);
    }

    #[test]
    #[ignore = "FANZA geo-blocked from NL"]
    fn pc_product_fixture() {
        let m = parse_product(PC_PRODUCT, "https://dlsoft.dmm.co.jp/detail/sample_0001/").unwrap();
        assert_eq!(m.title, "Testspel Een");
        assert_eq!(m.developer.as_deref(), Some("Test Brand"));
        assert_eq!(m.released.as_deref(), Some("2021-03-05"));
        assert_eq!(m.rating, Some(80));
        assert_eq!(m.tags, ["ADV", "学園", "Testreeks"]);
        assert_eq!(
            m.description.as_deref(),
            Some("Een korte beschrijving.\nTweede regel & meer.")
        );
        assert!(m.cover.as_deref().unwrap().ends_with("sample_0001pl.jpg"));
        assert_eq!(m.screenshots.len(), 2, "vreemde host valt weg");
        assert_eq!(m.external_ids["fanza"], "sample_0001");
        assert_eq!(m.role, Role::Supplementary);
    }

    #[test]
    #[ignore = "FANZA geo-blocked from NL"]
    fn doujin_product_fixture() {
        let m = parse_product(
            DJ_PRODUCT,
            "https://www.dmm.co.jp/dc/doujin/-/detail/=/cid=d_000001/",
        )
        .unwrap();
        assert_eq!(m.title, "Doujinspel Een");
        assert_eq!(m.developer.as_deref(), Some("Circle Een"));
        assert_eq!(m.released.as_deref(), Some("2020-12-24"));
        assert_eq!(m.rating, Some(90));
        assert_eq!(m.tags, ["RPG", "ファンタジー"]);
        assert_eq!(m.description.as_deref(), Some("Doujin beschrijving."));
        assert!(m.cover.as_deref().unwrap().ends_with("d_000001pr.jpg"));
        assert_eq!(m.screenshots.len(), 2);
        assert_eq!(m.external_ids["fanza"], "d_000001");
    }

    #[test]
    fn product_without_title_is_layout_error() {
        assert_eq!(
            parse_product(
                "<html><body></body></html>",
                "https://dlsoft.dmm.co.jp/detail/x1/"
            )
            .unwrap_err(),
            ScrapeError::Layout("title".into())
        );
    }
}
