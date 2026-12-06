//! DLsite (supplementary source): metadata via DLsite's product API, with as fallback the
//! Nuxt data embedded in the work page. Ported from the MIT plugin Mysterken/DLsiteMetadata
//! (see `THIRD_PARTY_LICENSES.md`).
//!
//! State of affairs when the fixtures were recorded (2026-12-02): `…/api/product/{site}/fetchProduct/…`
//! returned an HTML 404, the work page with `__NUXT_DATA__` did work. Therefore the source first tries
//! the API and after the first failure switches to the page (and remembers that).

use super::fetch::{MAX_PAGE_BYTES, Request};
use super::matching::{self, Confidence, Local};
use super::normalize::{code_in, url_file_code};
use super::{
    Candidate, Fetcher, MetaSource, Role, ScrapeError, ScrapedMeta, absolute, sel, text_of,
    url_encode, url_on_domain,
};
use scraper::Html;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const DOMAIN: &str = "dlsite.com";
const BASE: &str = "https://www.dlsite.com";
const HOSTS: &[&str] = &["img.dlsite.jp"];
/// Order in which the sites are tried (spec §5.4).
const SITES: [&str; 4] = ["maniax", "pro", "soft", "home"];
/// For VJ codes (commercial games) pro and soft come first.
const SITES_VJ: [&str; 4] = ["pro", "soft", "maniax", "home"];
const LOCALE: &str = "ja_JP";
/// Searches per call: the first title variant on all sites, the second only on the
/// two large sites.
const MAX_QUERIES: usize = 2;
/// Depth of the references in the Nuxt data (protection against circular references).
const MAX_DEPTH: usize = 48;
/// Maximum number of unpacked nodes per payload (the real payload has a few hundred).
const MAX_NODES: usize = 200_000;

/// Process-wide: the API gave a non-JSON response or 404 while the work page did work. The
/// registry creates a new `Dlsite` per call (per game), so the remembered state must not live in
/// the instance: otherwise every game costs a wasted API request.
static API_DEAD: AtomicBool = AtomicBool::new(false);

pub struct Dlsite {
    /// Points to `API_DEAD`; tests give each instance its own flag.
    api_dead: &'static AtomicBool,
}

impl Dlsite {
    pub fn new() -> Dlsite {
        Dlsite {
            api_dead: &API_DEAD,
        }
    }

    /// For tests: an instance with its own (fresh) flag, independent of the process-wide state.
    #[cfg(test)]
    fn isolated() -> Dlsite {
        Dlsite {
            api_dead: Box::leak(Box::new(AtomicBool::new(false))),
        }
    }
}

impl Default for Dlsite {
    fn default() -> Self {
        Dlsite::new()
    }
}

// --- requests ---

fn request(url: &str) -> Request {
    Request {
        // Cookies: `locale` selects the language, `loginchecked` skips the age page.
        cookies: vec![
            ("locale".into(), LOCALE.into()),
            ("loginchecked".into(), "1".into()),
        ],
        ..Request::get(url)
    }
}

fn api_url(site: &str, id: &str) -> String {
    format!(
        "{BASE}/{site}/api/product/{site}/fetchProduct/{id}?product_id={id}&product_type=work&locale={LOCALE}"
    )
}

fn page_url(site: &str, id: &str) -> String {
    format!("{BASE}/{site}/work/=/product_id/{id}.html?locale={LOCALE}")
}

fn search_url(site: &str, query: &str) -> String {
    // Spaces become `+`; the rest is percent-encoded.
    let q = query
        .split_whitespace()
        .map(url_encode)
        .collect::<Vec<_>>()
        .join("+");
    format!("{BASE}/{site}/fsr/=/language/jp/keyword/{q}/per_page/30/show_type/1/from/fs.header/")
}

// --- response from the API / the page ---

enum Reply {
    Product(Value),
    /// `meta.code == 400`: the work belongs to another site.
    WrongSite(String),
}

/// Reads a `{ meta, data }` response.
fn read_reply(v: &Value) -> Result<Reply, ScrapeError> {
    let meta = v.get("meta").filter(|m| m.is_object());
    if meta
        .and_then(|m| m.pointer("/restriction/hiddenByCountry"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Err(ScrapeError::Blocked);
    }
    let code = meta
        .and_then(|m| m.get("code"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    match code {
        404 => Err(ScrapeError::NotFound),
        400 => meta
            .and_then(|m| m.pointer("/correct/site_id"))
            .and_then(Value::as_str)
            .map(|s| Reply::WrongSite(s.to_string()))
            .ok_or_else(|| ScrapeError::Layout("title".into())),
        200 => v
            .get("data")
            .filter(|d| d.is_object())
            .map(|d| Reply::Product(d.clone()))
            .ok_or_else(|| ScrapeError::Layout("title".into())),
        _ => Err(ScrapeError::Layout("title".into())),
    }
}

/// The `{ meta, data }` response from the `__NUXT_DATA__` block of a work page. The data is
/// "devalue": one flat list in which every object property and list value is an index into that list;
/// `["ShallowReactive", index]` etc. are wrappers.
fn payload_from_page(html: &str, id: &str) -> Option<Value> {
    let doc = Html::parse_document(html);
    let script = doc.select(&sel("script#__NUXT_DATA__")).next()?;
    let raw: String = script.text().collect();
    let pool: Value = serde_json::from_str(raw.trim()).ok()?;
    let pool = pool.as_array()?;
    // Only the path root -> data -> dlsite-product-<id> is unpacked.
    let root = match pool.first()? {
        Value::Array(a) if a.len() == 2 && a[1].is_i64() => pool.get(a[1].as_u64()? as usize)?,
        r => r,
    };
    let data = raw_item(pool, root.get("data")?.as_i64()?)?;
    let idx = data.get(format!("dlsite-product-{id}"))?.as_i64()?;
    // Only the product itself is unpacked, with a bounded number of nodes.
    let mut r = Resolver {
        pool,
        budget: MAX_NODES,
        path: Vec::new(),
    };
    r.resolve(idx)
}

const WRAPPERS: [&str; 6] = [
    "ShallowReactive",
    "Reactive",
    "Ref",
    "ShallowRef",
    "EmptyRef",
    "EmptyShallowRef",
];

/// `pool[index]`, through wrappers (without unpacking further).
fn raw_item(pool: &[Value], index: i64) -> Option<&Value> {
    let mut item = pool.get(usize::try_from(index).ok()?)?;
    for _ in 0..8 {
        match item {
            Value::Array(a)
                if a.len() == 2
                    && a[0].as_str().is_some_and(|s| WRAPPERS.contains(&s))
                    && a[1].is_i64() =>
            {
                item = pool.get(usize::try_from(a[1].as_i64()?).ok()?)?;
            }
            _ => return Some(item),
        }
    }
    None
}

/// Unpacks the list. An index that is already on the current path (cycle) becomes `null`; the total
/// number of nodes is bounded, so that shared references with many branches do not explode.
struct Resolver<'a> {
    pool: &'a [Value],
    budget: usize,
    path: Vec<usize>,
}

impl Resolver<'_> {
    /// `None` if the depth or the budget is used up or the index falls outside the list.
    fn resolve(&mut self, index: i64) -> Option<Value> {
        // Negative indexes (undefined, NaN, ...) are `null`.
        let Ok(i) = usize::try_from(index) else {
            return Some(Value::Null);
        };
        if self.path.len() > MAX_DEPTH || self.budget == 0 {
            return None;
        }
        self.budget -= 1;
        if self.path.contains(&i) {
            return Some(Value::Null);
        }
        let item = self.pool.get(i)?;
        self.path.push(i);
        let out = self.unpack(item);
        self.path.pop();
        out
    }

    fn follow(&mut self, v: &Value) -> Option<Value> {
        match v.as_i64() {
            Some(i) if v.is_i64() || v.is_u64() => self.resolve(i),
            _ => Some(v.clone()),
        }
    }

    fn unpack(&mut self, item: &Value) -> Option<Value> {
        match item {
            Value::Object(o) => {
                let mut out = serde_json::Map::new();
                for (k, v) in o {
                    out.insert(k.clone(), self.follow(v)?);
                }
                Some(Value::Object(out))
            }
            Value::Array(a) => {
                if a.len() == 2
                    && a[0].as_str().is_some_and(|s| WRAPPERS.contains(&s))
                    && a[1].is_i64()
                {
                    return self.resolve(a[1].as_i64()?);
                }
                a.iter()
                    .map(|v| self.follow(v))
                    .collect::<Option<Vec<_>>>()
                    .map(Value::Array)
            }
            other => Some(other.clone()),
        }
    }
}

// --- field conversion ---

fn str_of<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// `//img.dlsite.jp/...` becomes `https://img.dlsite.jp/...`.
fn abs_img(url: &str) -> String {
    match url.strip_prefix("//") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_string(),
    }
}

/// HTML to plain text: `<br>` and block ends become line breaks.
fn html_to_text(html: &str) -> String {
    // Stray line breaks in the source are formatting; only `<br>` and block ends count.
    let mut s = html.replace(['\r', '\n'], "");
    for br in ["<br />", "<br/>", "<br>", "<BR>", "</p>", "</div>", "</li>"] {
        s = s.replace(br, "\n");
    }
    let frag = Html::parse_fragment(&s);
    let text: String = frag.root_element().text().collect();
    let mut lines: Vec<&str> = Vec::new();
    for l in text.lines().map(str::trim) {
        // Never more than one empty line in a row.
        if l.is_empty() && lines.last().is_none_or(|p| p.is_empty()) {
            continue;
        }
        lines.push(l);
    }
    lines.join("\n").trim().to_string()
}

fn description_of(data: &Value) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for block in data
        .get("introductions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(t) = str_of(block, "/title") {
            parts.push(t.to_string());
        }
        for item in block
            .get("body")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // Text blocks have `intro`, track lists `name`.
            let text = str_of(item, "/intro")
                .map(html_to_text)
                .or_else(|| str_of(item, "/name").map(str::to_string));
            if let Some(t) = text.filter(|t| !t.is_empty()) {
                parts.push(t);
            }
        }
    }
    let joined = parts.join("\n\n");
    if !joined.is_empty() {
        return Some(joined);
    }
    str_of(data, "/description")
        .or_else(|| str_of(data, "/short_introduction"))
        .map(html_to_text)
        .filter(|t| !t.is_empty())
}

/// Date (YYYY-MM-DD) of a unix time that marks the start of the day in Japanese time (UTC+9).
fn release_of(data: &Value) -> Option<String> {
    let ts = data.get("release_date")?.as_i64()?;
    let dt = chrono::DateTime::from_timestamp(ts + 9 * 3600, 0)?;
    Some(dt.format("%Y-%m-%d").to_string())
}

/// Average (1-5 stars) to 0-100; without ratings no score.
fn rating_of(data: &Value) -> Option<u8> {
    let r = data.get("rating")?;
    let count = r.get("count").and_then(Value::as_i64).unwrap_or(0);
    let avg = r.get("average").and_then(Value::as_f64)?;
    (count > 0).then(|| (avg * 20.0).round().clamp(0.0, 100.0) as u8)
}

fn age_of(data: &Value) -> Option<String> {
    match data.get("age_category").and_then(Value::as_i64)? {
        1 => Some("All ages".into()),
        2 => Some("R15".into()),
        3 => Some("R18".into()),
        _ => None,
    }
}

fn media_of(data: &Value) -> (Option<String>, Vec<String>) {
    let cover = str_of(data, "/image_main/original_url").map(abs_img);
    let mut shots: Vec<String> = Vec::new();
    for s in data
        .get("image_samples")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(u) = str_of(s, "/original_url").map(abs_img)
            && Some(&u) != cover.as_ref()
            && !shots.contains(&u)
        {
            shots.push(u);
        }
    }
    (cover, shots)
}

/// Converts the `data` object of a product. Only a missing title is an error.
fn parse_product(data: &Value, fallback_id: &str) -> Result<ScrapedMeta, ScrapeError> {
    let title = str_of(data, "/work_name")
        .ok_or_else(|| ScrapeError::Layout("title".into()))?
        .to_string();
    let id = str_of(data, "/product_id")
        .unwrap_or(fallback_id)
        .to_uppercase();
    let url = str_of(data, "/url").map(str::to_string).unwrap_or_else(|| {
        let site = str_of(data, "/site_id").unwrap_or("home");
        format!("{BASE}/{site}/work/=/product_id/{id}.html")
    });
    let mut alt_titles = Vec::new();
    if let Some(r) = str_of(data, "/work_name_romaji").filter(|r| *r != title) {
        alt_titles.push(r.to_string());
    }
    let mut tags: Vec<String> = Vec::new();
    for g in data
        .get("genres")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(n) = str_of(g, "/genre_name") {
            super::push_unique(&mut tags, n.to_string());
        }
    }
    let (cover, screenshots) = media_of(data);
    let mut external_ids = BTreeMap::new();
    external_ids.insert("rj".to_string(), id);
    Ok(ScrapedMeta {
        site: "dlsite".into(),
        url,
        title,
        developer: str_of(data, "/maker/maker_name").map(str::to_string),
        publisher: str_of(data, "/label/label_name")
            .or_else(|| str_of(data, "/label/name"))
            .or_else(|| str_of(data, "/label"))
            .map(str::to_string),
        description: description_of(data),
        tags,
        cover,
        screenshots,
        released: release_of(data),
        role: Role::Supplementary,
        alt_titles,
        rating: rating_of(data),
        age_rating: age_of(data),
        external_ids,
        ..ScrapedMeta::default()
    })
}

// --- fetching ---

/// Uppercase code (RJ/VJ/BJ/RE + digits) from a separate field.
fn clean_code(s: &str) -> Option<String> {
    code_in(s)
}

impl Dlsite {
    /// One site: first the API (unless it is already marked as broken), then the work page.
    /// `WrongSite` is only returned if the page also says the work belongs elsewhere.
    fn try_site(&self, id: &str, site: &str, f: &dyn Fetcher) -> Result<TrySite, ScrapeError> {
        if !self.api_dead.load(Ordering::Relaxed) {
            match f.send(&request(&api_url(site, id)), MAX_PAGE_BYTES) {
                Ok((body, _)) => match serde_json::from_str::<Value>(&body)
                    .map_err(|_| ScrapeError::Layout("title".into()))
                    .and_then(|v| read_reply(&v))
                {
                    Ok(Reply::Product(d)) => return Ok(TrySite::Product(d)),
                    Ok(Reply::WrongSite(s)) => return Ok(TrySite::Wrong(s)),
                    // A JSON response saying the work does not exist or is hidden.
                    Err(ScrapeError::NotFound) => return Ok(TrySite::Gone),
                    Err(e @ ScrapeError::Blocked) => return Err(e),
                    // No readable JSON: the API is gone, fall back to the page.
                    Err(_) => {}
                },
                // HTTP 404 without a readable body: can be a removed work or a dead API.
                Err(ScrapeError::NotFound) => {}
                Err(e) => return Err(e),
            }
            let via_page = self.page_product(id, site, f);
            if via_page.is_ok() {
                self.api_dead.store(true, Ordering::Relaxed);
            }
            return via_page;
        }
        self.page_product(id, site, f)
    }

    fn page_product(&self, id: &str, site: &str, f: &dyn Fetcher) -> Result<TrySite, ScrapeError> {
        // The work page also shows a work under a wrong site; a 404 is therefore final
        // (one request per missing work, not four).
        let (html, _) = match f.send(&request(&page_url(site, id)), MAX_PAGE_BYTES) {
            Ok(r) => r,
            Err(ScrapeError::NotFound) => return Ok(TrySite::Gone),
            Err(e) => return Err(e),
        };
        let payload =
            payload_from_page(&html, id).ok_or_else(|| ScrapeError::Layout("title".into()))?;
        match read_reply(&payload) {
            Ok(Reply::Product(d)) => Ok(TrySite::Product(d)),
            Ok(Reply::WrongSite(s)) => Ok(TrySite::Wrong(s)),
            Err(ScrapeError::NotFound) => Ok(TrySite::Gone),
            Err(e) => Err(e),
        }
    }

    /// Fetches the product: the sites in order (`first` first), with the right site on a 400.
    fn fetch_product(
        &self,
        id: &str,
        first: Option<&str>,
        f: &dyn Fetcher,
    ) -> Result<ScrapedMeta, ScrapeError> {
        let base: &[&str; 4] = if id.starts_with("VJ") {
            &SITES_VJ
        } else {
            &SITES
        };
        let mut order: Vec<String> = Vec::new();
        for s in first.into_iter().chain(base.iter().copied()) {
            if SITES.contains(&s) && !order.iter().any(|o| o == s) {
                order.push(s.to_string());
            }
        }
        let mut tried: Vec<String> = Vec::new();
        let mut queue: std::collections::VecDeque<String> = order.into();
        while let Some(site) = queue.pop_front() {
            if tried.contains(&site) {
                continue;
            }
            tried.push(site.clone());
            match self.try_site(id, &site, f) {
                Ok(TrySite::Product(d)) => return parse_product(&d, id),
                Ok(TrySite::Gone) => return Err(ScrapeError::NotFound),
                // The right site goes before the rest.
                Ok(TrySite::Wrong(s)) => {
                    if !tried.contains(&s) {
                        queue.push_front(s);
                    }
                }
                Err(ScrapeError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Err(ScrapeError::NotFound)
    }
}

enum TrySite {
    Product(Value),
    /// The API itself says the work no longer exists: do not search further.
    Gone,
    Wrong(String),
}

/// Site from a work URL (`/home/work/=/...`).
fn site_of_url(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    let first = u.path_segments()?.next()?.to_string();
    SITES.contains(&first.as_str()).then_some(first)
}

/// The phase 5 title guard for a direct hit: a code the game itself carries
/// (folder name) is enough; a code from `externalIds` must also fit the title.
fn passes_guard(local: &Local, meta: &ScrapedMeta, code: &str) -> bool {
    std::iter::once(meta.title.as_str())
        .chain(meta.alt_titles.iter().map(String::as_str))
        .any(|t| {
            let c = Candidate {
                site: "dlsite".into(),
                title: t.to_string(),
                url: meta.url.clone(),
                thumb: None,
                developer: meta.developer.clone(),
                version: None,
                rj_code: Some(code.to_string()),
                raw_title: Some(t.to_string()),
            };
            matching::score(local, &c).1 != Confidence::Unlikely
        })
}

impl MetaSource for Dlsite {
    fn id(&self) -> &'static str {
        "dlsite"
    }

    fn role(&self) -> Role {
        Role::of_site("dlsite")
    }

    fn search(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
        let queries = super::worker::queries_for(local.title);
        let mut last_err: Option<ScrapeError> = None;
        for (qi, q) in queries.iter().take(MAX_QUERIES).enumerate() {
            if q.trim().is_empty() {
                continue;
            }
            // The second title variant only on the large sites.
            let sites: &[&str] = if qi == 0 { &SITES } else { &SITES[..1] };
            for site in sites
                .iter()
                .chain(if qi == 0 { &[][..] } else { &["home"][..] })
            {
                match f.send(&request(&search_url(site, q)), MAX_PAGE_BYTES) {
                    Ok((html, url)) => {
                        let found = parse_search(&html, &url);
                        if !found.is_empty() {
                            return Ok(found);
                        }
                    }
                    Err(ScrapeError::NotFound) => {}
                    Err(e) => last_err = Some(e),
                }
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(Vec::new()),
        }
    }

    fn direct(
        &self,
        local: &Local,
        ext: &BTreeMap<String, String>,
        f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        let code = local
            .rj_code
            .and_then(clean_code)
            .or_else(|| ext.get("rj").and_then(|r| clean_code(r)))?;
        Some(
            self.fetch_product(&code, None, f)
                .and_then(|m| match m.external_ids.get("rj") {
                    // The found code (that of the page) must pass the title guard.
                    Some(got) if passes_guard(local, &m, got) => Ok(m),
                    _ => Err(ScrapeError::Mismatch),
                }),
        )
    }

    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let id = c
            .rj_code
            .clone()
            .or_else(|| url_file_code(&c.url))
            .ok_or_else(|| ScrapeError::Layout("title".into()))?;
        self.fetch_product(&id, site_of_url(&c.url).as_deref(), f)
    }

    fn owns_url(&self, url: &str) -> bool {
        url_on_domain(url, DOMAIN)
    }

    fn image_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }
}

// --- search page ---

/// Candidates from a search page: rows of `.work_1col_table.n_worklist`.
fn parse_search(html: &str, base: &str) -> Vec<Candidate> {
    let doc = Html::parse_document(html);
    let rows = sel(".work_1col_table.n_worklist tr");
    let link = sel(".work_name a");
    let maker = sel(".maker_name a");
    let thumb = sel("thumb-with-ng-filter-block");
    let mut out: Vec<Candidate> = Vec::new();
    for row in doc.select(&rows) {
        let Some(a) = row.select(&link).next() else {
            continue;
        };
        let Some(url) = a.value().attr("href").and_then(|h| absolute(base, h)) else {
            continue;
        };
        let title = text_of(a);
        if title.is_empty() || out.iter().any(|c| c.url == url) {
            continue;
        }
        let rj_code = row
            .value()
            .attr("data-list_item_product_id")
            .and_then(clean_code)
            .or_else(|| url_file_code(&url));
        out.push(Candidate {
            site: "dlsite".into(),
            title: title.clone(),
            url,
            thumb: row
                .select(&thumb)
                .next()
                .and_then(|t| t.value().attr(":thumb-candidates"))
                .and_then(thumb_from_candidates),
            developer: row
                .select(&maker)
                .next()
                .map(text_of)
                .filter(|d| !d.is_empty()),
            version: None,
            rj_code,
            raw_title: Some(title),
        });
    }
    out
}

/// First `//img.dlsite.jp/...` address from `['//img…webp','//img…jpg']`; jpg is preferred.
fn thumb_from_candidates(attr: &str) -> Option<String> {
    let urls: Vec<&str> = attr
        .split('\'')
        .filter(|s| s.contains("img.dlsite.jp"))
        .collect();
    urls.iter()
        .find(|u| u.ends_with(".jpg"))
        .or_else(|| urls.first())
        .map(|u| abs_img(u))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    const PRODUCT: &str = include_str!("../../tests/fixtures/scrape/dlsite/product.json");
    const WRONG_SITE: &str =
        include_str!("../../tests/fixtures/scrape/dlsite/product_wrongsite.json");
    const NOT_FOUND: &str = include_str!("../../tests/fixtures/scrape/dlsite/product_404.json");
    const HIDDEN: &str = include_str!("../../tests/fixtures/scrape/dlsite/product_hidden.json");
    const WORK_PAGE: &str = include_str!("../../tests/fixtures/scrape/dlsite/work_page.html");
    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/dlsite/search.html");
    const SEARCH_EXACT: &str = include_str!("../../tests/fixtures/scrape/dlsite/search_exact.html");
    const SEARCH_EMPTY: &str = include_str!("../../tests/fixtures/scrape/dlsite/search_empty.html");

    const ID: &str = "RJ104685";

    /// Fake fetcher: a fixed response per URL; records the requested URLs.
    #[derive(Default)]
    struct Scripted {
        replies: Mutex<HashMap<String, Result<String, ScrapeError>>>,
        calls: Mutex<Vec<String>>,
        cookies: Mutex<Vec<Vec<(String, String)>>>,
    }
    impl Scripted {
        fn on(self, url: String, r: Result<&str, ScrapeError>) -> Scripted {
            self.replies
                .lock()
                .unwrap()
                .insert(url, r.map(str::to_string));
            self
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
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
            self.calls.lock().unwrap().push(req.url.clone());
            self.cookies.lock().unwrap().push(req.cookies.clone());
            self.replies
                .lock()
                .unwrap()
                .get(&req.url)
                .cloned()
                .unwrap_or(Err(ScrapeError::NotFound))
                .map(|t| (t, req.url.clone()))
        }
    }

    fn product_data() -> Value {
        let v: Value = serde_json::from_str(PRODUCT).unwrap();
        match read_reply(&v).unwrap() {
            Reply::Product(d) => d,
            Reply::WrongSite(_) => panic!("product"),
        }
    }

    #[test]
    fn parses_the_product_fields() {
        let m = parse_product(&product_data(), ID).unwrap();
        assert_eq!(m.site, "dlsite");
        assert_eq!(m.title, "バトルテール");
        assert_eq!(m.developer.as_deref(), Some("キャットワークス"));
        assert_eq!(
            m.url,
            "https://www.dlsite.com/home/work/=/product_id/RJ104685.html"
        );
        assert_eq!(m.released.as_deref(), Some("2012-10-27"));
        assert_eq!(m.tags, ["3D作品", "感動", "女王様/お姫様", "ポニーテール"]);
        assert_eq!(m.age_rating.as_deref(), Some("All ages"));
        assert_eq!(m.rating, None); // no ratings
        assert_eq!(m.external_ids.get("rj").map(String::as_str), Some(ID));
        assert_eq!(m.alt_titles, ["batoruteeru"]);
        assert_eq!(m.role, Role::Supplementary);
        assert_eq!(
            m.cover.as_deref(),
            Some("https://img.dlsite.jp/modpub/images2/work/doujin/RJ105000/RJ104685_img_main.jpg")
        );
        assert_eq!(m.screenshots.len(), 3);
        assert!(
            m.screenshots
                .iter()
                .all(|s| s.starts_with("https://img.dlsite.jp/"))
        );
        let d = m.description.unwrap();
        assert!(d.starts_with("走って、蹴って、斬りまくる"), "{d}");
        assert!(d.contains("ストーリー\n古来より"), "{d}");
        assert!(!d.contains('<') && !d.contains('\r'), "{d}");
        assert!(d.contains("http://www.ytg.janis.or.jp/~catwerx/index.html"));
    }

    #[test]
    fn rating_age_publisher_and_fallbacks() {
        let d: Value = serde_json::json!({
            "product_id": "rj01", "work_name": " Titel ", "age_category": 3,
            "rating": {"count": 12, "average": 4.5},
            "label": {"label_name": "Uitgever"},
            "description": "Kort<br />verhaal",
            "genres": [{"genre_name": "A"}, {"genre_name": "A"}, {"genre_name": ""}],
            "release_date": 1351263600, "site_id": "maniax"
        });
        let m = parse_product(&d, "RJ999").unwrap();
        assert_eq!(m.title, "Titel");
        assert_eq!(m.rating, Some(90));
        assert_eq!(m.age_rating.as_deref(), Some("R18"));
        assert_eq!(m.publisher.as_deref(), Some("Uitgever"));
        assert_eq!(m.description.as_deref(), Some("Kort\nverhaal"));
        assert_eq!(m.tags, ["A"]);
        assert_eq!(m.external_ids["rj"], "RJ01");
        assert_eq!(
            m.url,
            "https://www.dlsite.com/maniax/work/=/product_id/RJ01.html"
        );
        // Zero ratings: no score; without a title: Layout.
        let none = serde_json::json!({"work_name": "x", "rating": {"count": 0, "average": 0}});
        assert_eq!(parse_product(&none, "RJ1").unwrap().rating, None);
        assert!(matches!(
            parse_product(&serde_json::json!({"product_id": "RJ1"}), "RJ1"),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn nuxt_payload_matches_api_shape() {
        let from_page = payload_from_page(WORK_PAGE, ID).expect("payload");
        let api: Value = serde_json::from_str(PRODUCT).unwrap();
        assert_eq!(from_page, api);
        assert!(payload_from_page(WORK_PAGE, "RJ1").is_none());
        assert!(payload_from_page("<html></html>", ID).is_none());
    }

    #[test]
    fn nuxt_payload_survives_cycles_and_junk() {
        let page = r#"<script id="__NUXT_DATA__">[{"data":1},{"dlsite-product-RJ1":2},{"loop":2,"x":3},["Reactive",4],5]</script>"#;
        // Circular reference: the index already on the path becomes null.
        assert_eq!(
            payload_from_page(page, "RJ1"),
            Some(serde_json::json!({"loop": null, "x": 5}))
        );
        // Cycle with branching 2 (a and b both point to themselves) and a list of
        // self-references: finishes without hanging.
        let fan = r#"<script id="__NUXT_DATA__">[{"data":1},{"dlsite-product-RJ1":2},{"a":2,"b":2,"c":3},[3,3,3,2,2,2]]</script>"#;
        let t = std::time::Instant::now();
        assert_eq!(
            payload_from_page(fan, "RJ1"),
            Some(
                serde_json::json!({"a": null, "b": null, "c": [null, null, null, null, null, null]})
            )
        );
        // Shared (non-cyclic) references with branching 2 over 60 levels: 2^60 paths without
        // budget; now `None` as soon as the node budget runs out.
        let mut pool = vec![
            serde_json::json!({"data": 1}),
            serde_json::json!({"dlsite-product-RJ1": 2}),
        ];
        for i in 2..62 {
            pool.push(serde_json::json!({"a": i + 1, "b": i + 1}));
        }
        pool.push(serde_json::json!(7));
        let dag = format!(
            r#"<script id="__NUXT_DATA__">{}</script>"#,
            serde_json::Value::Array(pool)
        );
        assert_eq!(payload_from_page(&dag, "RJ1"), None);
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
        let bad = r#"<script id="__NUXT_DATA__">{niet json</script>"#;
        assert!(payload_from_page(bad, "RJ1").is_none());
    }

    #[test]
    fn read_reply_codes() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert!(matches!(
            read_reply(&v(NOT_FOUND)),
            Err(ScrapeError::NotFound)
        ));
        assert!(matches!(read_reply(&v(HIDDEN)), Err(ScrapeError::Blocked)));
        assert!(matches!(
            read_reply(&v(WRONG_SITE)),
            Ok(Reply::WrongSite(s)) if s == "home"
        ));
        assert!(matches!(
            read_reply(&v(r#"{"meta":{"code":500}}"#)),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn wrong_site_follows_the_correct_site_id() {
        let f = Scripted::default()
            .on(api_url("maniax", ID), Ok(WRONG_SITE))
            .on(api_url("home", ID), Ok(PRODUCT));
        let m = Dlsite::isolated().fetch_product(ID, None, &f).unwrap();
        assert_eq!(m.title, "バトルテール");
        assert_eq!(f.calls(), [api_url("maniax", ID), api_url("home", ID)]);
        // Every request carries the cookies for language and age check.
        let c = f.cookies.lock().unwrap();
        assert!(c.iter().all(|c| {
            c.contains(&("locale".into(), "ja_JP".into()))
                && c.contains(&("loginchecked".into(), "1".into()))
        }));
    }

    #[test]
    fn api_json_404_and_hidden_stop_at_once() {
        let f = Scripted::default().on(api_url("maniax", ID), Ok(NOT_FOUND));
        assert_eq!(
            Dlsite::isolated().fetch_product(ID, None, &f).unwrap_err(),
            ScrapeError::NotFound
        );
        assert_eq!(f.calls().len(), 1);
        let f = Scripted::default().on(api_url("maniax", ID), Ok(HIDDEN));
        assert_eq!(
            Dlsite::isolated().fetch_product(ID, None, &f).unwrap_err(),
            ScrapeError::Blocked
        );
    }

    #[test]
    fn falls_back_to_the_work_page_and_remembers_it() {
        // The API gives HTTP 404 (as at recording time), the work page works.
        let f = Scripted::default().on(page_url("maniax", ID), Ok(WORK_PAGE));
        let src = Dlsite::isolated();
        let m = src.fetch_product(ID, None, &f).unwrap();
        assert_eq!(m.title, "バトルテール");
        assert_eq!(f.calls(), [api_url("maniax", ID), page_url("maniax", ID)]);
        // Second time: the API is skipped.
        let m = src.fetch_product(ID, None, &f).unwrap();
        assert_eq!(m.title, "バトルテール");
        assert_eq!(f.calls().len(), 3);
        assert_eq!(f.calls()[2], page_url("maniax", ID));
    }

    #[test]
    fn html_instead_of_json_also_falls_back() {
        let f = Scripted::default()
            .on(
                api_url("maniax", ID),
                Ok("<!DOCTYPE html><title>404 | DLsite</title>"),
            )
            .on(page_url("maniax", ID), Ok(WORK_PAGE));
        assert!(Dlsite::isolated().fetch_product(ID, None, &f).is_ok());
    }

    #[test]
    fn missing_everywhere_is_not_found_and_vj_prefers_pro() {
        let f = Scripted::default();
        let src = Dlsite::isolated();
        assert_eq!(
            src.fetch_product("VJ01000001", None, &f).unwrap_err(),
            ScrapeError::NotFound
        );
        // One API request and one page request, not eight.
        let calls = f.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].contains("/pro/"), "{calls:?}");
        // With a known dead API: only the page.
        let f = Scripted::default();
        src.api_dead.store(true, Ordering::Relaxed);
        assert_eq!(
            src.fetch_product(ID, None, &f).unwrap_err(),
            ScrapeError::NotFound
        );
        assert_eq!(f.calls(), [page_url("maniax", ID)]);
        // A different error (network) stops immediately.
        let f =
            Scripted::default().on(api_url("maniax", ID), Err(ScrapeError::Network("x".into())));
        assert!(matches!(
            Dlsite::isolated().fetch_product(ID, None, &f),
            Err(ScrapeError::Network(_))
        ));
    }

    #[test]
    fn api_state_is_shared_between_registry_instances() {
        // The registry builds a new Dlsite per game: the flag must be process-wide.
        assert!(std::ptr::eq(Dlsite::new().api_dead, Dlsite::new().api_dead));
        // A second instance with the same flag skips the API after a first fallback.
        let f = Scripted::default().on(page_url("maniax", ID), Ok(WORK_PAGE));
        let first = Dlsite::isolated();
        first.fetch_product(ID, None, &f).unwrap();
        let second = Dlsite {
            api_dead: first.api_dead,
        };
        second.fetch_product(ID, None, &f).unwrap();
        assert_eq!(
            f.calls(),
            [
                api_url("maniax", ID),
                page_url("maniax", ID),
                page_url("maniax", ID)
            ]
        );
    }

    #[test]
    fn page_hidden_by_country_is_blocked() {
        let hidden_page = format!(
            r#"<script id="__NUXT_DATA__">[{{"data":1}},{{"dlsite-product-{ID}":2}},{{"meta":3,"data":6}},{{"code":4,"restriction":5}},200,{{"hiddenByCountry":true}},{{"work_name":7}},"x"]</script>"#
        );
        let f = Scripted::default().on(page_url("maniax", ID), Ok(&hidden_page));
        assert_eq!(
            Dlsite::isolated().fetch_product(ID, None, &f).unwrap_err(),
            ScrapeError::Blocked
        );
    }

    #[test]
    fn search_rows() {
        let c = parse_search(SEARCH, "https://www.dlsite.com/home/fsr/=/x");
        assert_eq!(c.len(), 4, "{c:?}");
        let first = &c[0];
        assert_eq!(first.site, "dlsite");
        assert_eq!(first.rj_code.as_deref(), Some("RJ01753547"));
        assert_eq!(first.developer.as_deref(), Some("アトリエメール"));
        assert_eq!(
            first.url,
            "https://www.dlsite.com/home/work/=/product_id/RJ01753547.html"
        );
        assert!(first.title.starts_with("【アズールレーンASMR】"));
        assert!(
            first
                .thumb
                .as_deref()
                .is_some_and(|t| t.starts_with("https://img.dlsite.jp/") && t.ends_with(".jpg")),
            "{:?}",
            first.thumb
        );
        let exact = parse_search(SEARCH_EXACT, "https://www.dlsite.com/home/fsr/=/x");
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].title, "バトルテール");
        assert_eq!(exact[0].rj_code.as_deref(), Some(ID));
        assert!(parse_search(SEARCH_EMPTY, "https://www.dlsite.com/").is_empty());
        assert!(parse_search("", "https://www.dlsite.com/").is_empty());
    }

    #[test]
    fn search_url_encoding_and_flow() {
        assert_eq!(
            search_url("home", "Battle Tail"),
            "https://www.dlsite.com/home/fsr/=/language/jp/keyword/Battle+Tail/per_page/30/show_type/1/from/fs.header/"
        );
        // The first result wins; no further sites.
        let f = Scripted::default()
            .on(search_url("maniax", "バトルテール"), Ok(SEARCH_EMPTY))
            .on(search_url("pro", "バトルテール"), Ok(SEARCH_EMPTY))
            .on(search_url("soft", "バトルテール"), Ok(SEARCH_EMPTY))
            .on(search_url("home", "バトルテール"), Ok(SEARCH_EXACT));
        let local = Local {
            title: "バトルテール",
            ..Local::default()
        };
        let c = Dlsite::isolated().search(&local, &f).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(f.calls().len(), 4);
        // Nothing found is not an error.
        let f = Scripted::default();
        assert_eq!(Dlsite::isolated().search(&local, &f).unwrap(), vec![]);
    }

    #[test]
    fn direct_uses_code_from_folder_and_passes_guard() {
        let f = Scripted::default()
            .on(api_url("maniax", ID), Ok(WRONG_SITE))
            .on(api_url("home", ID), Ok(PRODUCT));
        // Code from the folder name: enough, even if the title does not look alike.
        let local = Local {
            title: "Battle Tail",
            rj_code: Some("rj104685"),
            ..Local::default()
        };
        let m = Dlsite::isolated()
            .direct(&local, &BTreeMap::new(), &f)
            .unwrap()
            .unwrap();
        assert_eq!(m.title, "バトルテール");
    }

    #[test]
    fn direct_rj_guard_mismatch_is_not_applied() {
        let f = Scripted::default().on(api_url("maniax", ID), Ok(PRODUCT));
        let ext = BTreeMap::from([("rj".to_string(), ID.to_string())]);
        // Code only from externalIds and a completely different title: Mismatch.
        let other = Local {
            title: "Totally Different Game",
            ..Local::default()
        };
        assert_eq!(
            Dlsite::isolated()
                .direct(&other, &ext, &f)
                .unwrap()
                .unwrap_err(),
            ScrapeError::Mismatch
        );
        // Same code and a matching (romaji) title: applied.
        let same = Local {
            title: "batoruteeru",
            ..Local::default()
        };
        assert!(Dlsite::isolated().direct(&same, &ext, &f).unwrap().is_ok());
        // A different code in the folder than the page returns: Mismatch.
        let wrong_code = Local {
            title: "Totally Different Game",
            rj_code: Some("RJ999999"),
            ..Local::default()
        };
        let f = Scripted::default().on(api_url("maniax", "RJ999999"), Ok(PRODUCT));
        assert_eq!(
            Dlsite::isolated()
                .direct(&wrong_code, &BTreeMap::new(), &f)
                .unwrap()
                .unwrap_err(),
            ScrapeError::Mismatch
        );
    }

    #[test]
    fn direct_without_a_code_does_nothing() {
        let local = Local {
            title: "Iets",
            ..Local::default()
        };
        let f = Scripted::default();
        assert!(
            Dlsite::isolated()
                .direct(&local, &BTreeMap::new(), &f)
                .is_none()
        );
        assert!(f.calls().is_empty());
    }

    #[test]
    fn fetch_uses_candidate_code_and_url_site() {
        let f = Scripted::default().on(api_url("home", ID), Ok(PRODUCT));
        let c = Candidate {
            site: "dlsite".into(),
            title: "x".into(),
            url: "https://www.dlsite.com/home/work/=/product_id/RJ104685.html".into(),
            thumb: None,
            developer: None,
            version: None,
            rj_code: Some(ID.into()),
            raw_title: None,
        };
        let m = Dlsite::isolated().fetch(&c, &f).unwrap();
        assert_eq!(m.title, "バトルテール");
        // The site from the URL goes first: one request.
        assert_eq!(f.calls().len(), 1);
    }

    #[test]
    fn source_basics() {
        let s = Dlsite::isolated();
        assert_eq!(s.id(), "dlsite");
        assert_eq!(s.role(), Role::Supplementary);
        assert!(s.owns_url("https://www.dlsite.com/home/work/=/product_id/RJ1.html"));
        assert!(!s.owns_url("https://evildlsite.com/x"));
        assert!(!s.owns_url("https://img.dlsite.jp/x"));
        assert_eq!(s.image_hosts(), ["img.dlsite.jp"]);
    }
}
