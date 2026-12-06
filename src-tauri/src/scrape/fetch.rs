//! HTTP with politeness rules: one request per 3 s per host, cache for pages and
//! search results, timeout, size limits. The network sits behind `Transport` so tests
//! need no connection.

use super::model::ScrapeError;
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_PAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
pub const HOST_INTERVAL_MS: u64 = 3_000;
pub const PAGE_TTL_SECS: u64 = 7 * 24 * 3600;
pub const SEARCH_TTL_SECS: u64 = 24 * 3600;
const TIMEOUT_SECS: u64 = 20;

pub trait Fetcher: Send + Sync {
    fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError>;
    /// Like `get_text`, plus the final URL after redirects (needed for relative links).
    /// By default that is the requested URL.
    fn get_text_with_url(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        self.get_text(url, max).map(|t| (t, url.to_string()))
    }
    /// Like `get_text_with_url`, but without reading the page cache (explicit refresh by the
    /// user). By default the same as `get_text_with_url`.
    fn get_text_fresh(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        self.get_text_with_url(url, max)
    }
    /// Returns the bytes and the Content-Type (without parameters, lowercase).
    fn get_bytes(&self, url: &str, max: usize) -> Result<(Vec<u8>, String), ScrapeError>;
    /// General request (POST, headers, cookies). Returns (text, final URL). By default
    /// only a plain GET without extras, via `get_text_with_url`.
    fn send(&self, req: &Request, max: usize) -> Result<(String, String), ScrapeError> {
        if req.method == "GET"
            && matches!(req.body, Body::None)
            && req.headers.is_empty()
            && req.cookies.is_empty()
        {
            self.get_text_with_url(&req.url, max)
        } else {
            Err(ScrapeError::Network("unsupported".into()))
        }
    }
}

/// Content of a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    None,
    Form(Vec<(String, String)>),
    Json(serde_json::Value),
}

/// A general HTTP request.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// "GET" or "POST".
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Sent as one `Cookie` header (`name=value; name2=value2`).
    pub cookies: Vec<(String, String)>,
    pub body: Body,
    /// Headers whose value must never end up in the cache key or on disk (e.g.
    /// Authorization). Compared case-insensitively.
    pub secret_headers: Vec<String>,
    pub cache: bool,
}

impl Request {
    pub fn get(url: &str) -> Request {
        Request {
            method: "GET",
            url: url.to_string(),
            headers: Vec::new(),
            cookies: Vec::new(),
            body: Body::None,
            secret_headers: Vec::new(),
            cache: true,
        }
    }

    fn is_secret(&self, name: &str) -> bool {
        self.secret_headers
            .iter()
            .any(|h| h.eq_ignore_ascii_case(name))
    }
}

/// Form data as `a=b&c=d` with percent-encoding.
fn form_encode(pairs: &[(String, String)]) -> String {
    let mut u = reqwest::Url::parse("http://x/").expect("vaste URL");
    u.query_pairs_mut()
        .extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    u.query().unwrap_or("").to_string()
}

/// Stable cache key: method, URL, non-secret headers, cookies and content. Values of
/// `secret_headers` are not included.
pub fn request_cache_key(req: &Request) -> String {
    let mut s = format!("{}\n{}\n", req.method, req.url);
    let mut headers: Vec<(String, &str)> = req
        .headers
        .iter()
        .filter(|(k, _)| !req.is_secret(k))
        .map(|(k, v)| (k.to_lowercase(), v.as_str()))
        .collect();
    headers.sort();
    for (k, v) in headers {
        s.push_str(&format!("h:{k}={v}\n"));
    }
    for (k, v) in &req.cookies {
        s.push_str(&format!("c:{k}={v}\n"));
    }
    match &req.body {
        Body::None => {}
        Body::Form(p) => s.push_str(&format!("form:{}", form_encode(p))),
        Body::Json(v) => s.push_str(&format!("json:{v}")),
    }
    cache_key(&s)
}

/// Response of the underlying connection.
pub struct TransportResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// URL after following redirects.
    pub final_url: String,
}

/// An error page is never read beyond this size.
const ERROR_BODY_MAX: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 5;
/// Hosts a redirect may always go to (image hosts of all sites).
const EXTRA_REDIRECT_HOSTS: &[&str] =
    &["attachments.f95zone.to", "preview.f95zone.to", "f95zone.to"];

pub trait Transport: Send + Sync {
    /// Fetches `url` and reads at most `max + 1` bytes (so that too large is recognizable).
    fn get(&self, url: &str, max: usize) -> Result<TransportResponse, ScrapeError>;
    /// General request with method, headers, cookies and content.
    fn send(&self, req: &Request, max: usize) -> Result<TransportResponse, ScrapeError>;
}

/// Time and sleeping, replaceable in tests.
pub trait Clock: Send + Sync {
    /// Monotonic milliseconds.
    fn now_ms(&self) -> u64;
    fn unix_secs(&self) -> u64;
    fn sleep_ms(&self, ms: u64);
}

pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> SystemClock {
        SystemClock {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn unix_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

pub struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

/// Last two labels of a host name ("www.ryuugames.com" becomes "ryuugames.com").
fn registrable(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').collect();
    labels[labels.len().saturating_sub(2)..].join(".")
}

/// An IP literal that points to the own or local network.
fn is_private_ip_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    match h.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => {
            a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(a)) => {
            let seg = a.segments()[0];
            a.is_loopback()
                || a.is_unspecified()
                || (seg & 0xfe00) == 0xfc00
                || (seg & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

/// May a redirect from `previous` (the hop before; `chain_len` hops so far) to `next`
/// be followed? At most 5 hops, no https to http, no private IP literals, and only
/// to the same registrable domain as the original request or an allowed host.
pub fn redirect_allowed(
    origin: &reqwest::Url,
    previous: &reqwest::Url,
    chain_len: usize,
    next: &reqwest::Url,
    allow: &[String],
) -> bool {
    if chain_len > MAX_REDIRECTS {
        return false;
    }
    if !matches!(next.scheme(), "http" | "https") {
        return false;
    }
    if previous.scheme() == "https" && next.scheme() == "http" {
        return false;
    }
    let Some(host) = next.host_str().map(str::to_lowercase) else {
        return false;
    };
    if is_private_ip_host(&host) {
        return false;
    }
    let origin_host = origin.host_str().unwrap_or("").to_lowercase();
    registrable(&host) == registrable(&origin_host) || allow.contains(&host)
}

impl ReqwestTransport {
    pub fn new() -> Result<ReqwestTransport, ScrapeError> {
        let mut allow: Vec<String> = EXTRA_REDIRECT_HOSTS.iter().map(|s| s.to_string()).collect();
        for s in super::open_sources() {
            allow.extend(s.image_hosts().iter().map(|h| h.to_string()));
        }
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            let ok = {
                let prev = attempt.previous();
                match (prev.first(), prev.last()) {
                    (Some(origin), Some(last)) => {
                        redirect_allowed(origin, last, prev.len(), attempt.url(), &allow)
                    }
                    _ => false,
                }
            };
            if ok { attempt.follow() } else { attempt.stop() }
        });
        let client = reqwest::blocking::Client::builder()
            .redirect(policy)
            .user_agent(format!(
                "PgameLauncher/{} (personal library)",
                env!("CARGO_PKG_VERSION")
            ))
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .build()
            .map_err(|e| ScrapeError::Network(e.to_string()))?;
        Ok(ReqwestTransport { client })
    }
}

impl Transport for ReqwestTransport {
    fn get(&self, url: &str, max: usize) -> Result<TransportResponse, ScrapeError> {
        let mut req = self.client.get(url);
        // F95Zone images sometimes check the referer.
        if super::host_of(url).is_some_and(|h| h.ends_with(".f95zone.to")) {
            req = req.header(reqwest::header::REFERER, "https://f95zone.to/");
        }
        Self::finish(req, max)
    }

    fn send(&self, r: &Request, max: usize) -> Result<TransportResponse, ScrapeError> {
        let mut req = match r.method {
            "GET" => self.client.get(&r.url),
            "POST" => self.client.post(&r.url),
            m => return Err(ScrapeError::Network(format!("unsupported method {m}"))),
        };
        if super::host_of(&r.url).is_some_and(|h| h.ends_with(".f95zone.to")) {
            req = req.header(reqwest::header::REFERER, "https://f95zone.to/");
        }
        for (k, v) in &r.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if !r.cookies.is_empty() {
            let c: Vec<String> = r.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
            req = req.header(reqwest::header::COOKIE, c.join("; "));
        }
        req = match &r.body {
            Body::None => req,
            Body::Form(p) => req
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(form_encode(p)),
            Body::Json(v) => req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(v.to_string()),
        };
        Self::finish(req, max)
    }
}

impl ReqwestTransport {
    /// Sends and reads the response with the size limit of `get`.
    fn finish(
        req: reqwest::blocking::RequestBuilder,
        max: usize,
    ) -> Result<TransportResponse, ScrapeError> {
        let resp = req
            .send()
            .map_err(|e| ScrapeError::Network(e.without_url().to_string()))?;
        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let final_url = resp.url().to_string();
        // On an error status we only read a small piece (enough to recognize a verification
        // page).
        let limit = if (200..300).contains(&status) {
            max
        } else {
            max.min(ERROR_BODY_MAX)
        };
        let mut body = Vec::new();
        resp.take(limit as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| ScrapeError::Network(e.to_string()))?;
        Ok(TransportResponse {
            status,
            content_type,
            body,
            final_url,
        })
    }
}

/// Stable 64-bit FNV-1a hash (independent of the Rust version).
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A cache file must be this old (seconds) before `prune_cache` cleans it up.
pub const CACHE_PRUNE_SECS: u64 = 30 * 24 * 3600;

/// Deletes regular files directly in the own cache folder that are older than `max_age_secs`
/// (pages and leftovers of temporary files). Subfolders, symlinks and junctions are left
/// alone. Returns the number of deleted files.
pub fn prune_cache(dir: &std::path::Path, max_age_secs: u64) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(md) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !md.is_file() || md.file_type().is_symlink() || crate::attachments::is_reparse(&md) {
            continue;
        }
        let old = md
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age.as_secs() > max_age_secs);
        if old && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

pub fn cache_key(url: &str) -> String {
    format!("{:016x}", fnv1a64(url.as_bytes()))
}

fn is_search_url(url: &str) -> bool {
    url.contains("?s=") || url.contains("&s=") || url.contains("?q=") || url.contains("/search")
}

/// Is this a Cloudflare verification page?
pub fn is_challenge_page(html: &str) -> bool {
    let head: String = html.chars().take(8192).collect::<String>().to_lowercase();
    let mut from = 0;
    while let Some(i) = head[from..].find("<title") {
        let start = from + i + "<title".len();
        // "<title>" or "<title attr=...>", not "<titlefoo>".
        if head[start..].starts_with(|c: char| c == '>' || c.is_whitespace()) {
            if let Some(gt) = head[start..].find('>') {
                return head[start + gt + 1..]
                    .trim_start()
                    .starts_with("just a moment");
            }
            return false;
        }
        from = start;
    }
    false
}

use super::host_of;

/// Tracks per host when the next request is allowed. The slot is reserved under the mutex's
/// lock; the sleeping happens outside it, so other hosts do not wait.
pub(crate) struct Limiter {
    next_slot: Mutex<HashMap<String, u64>>,
    interval_ms: u64,
}

impl Limiter {
    pub(crate) fn new(interval_ms: u64) -> Limiter {
        Limiter {
            next_slot: Mutex::new(HashMap::new()),
            interval_ms,
        }
    }

    pub(crate) fn wait(&self, clock: &dyn Clock, host: &str) {
        let (slot, now) = {
            let mut map = self.next_slot.lock().unwrap_or_else(|e| e.into_inner());
            let now = clock.now_ms();
            let slot = map.get(host).map_or(now, |&next| next.max(now));
            map.insert(host.to_string(), slot.saturating_add(self.interval_ms));
            (slot, now)
        };
        if slot > now {
            clock.sleep_ms(slot - now);
        }
    }
}

/// Fetches pages and images. Share one `Arc<HttpFetcher>` between all threads and tasks:
/// the limiter (one request per 3 s per host) only works within one instance.
pub struct HttpFetcher {
    cache_dir: Option<PathBuf>,
    transport: Arc<dyn Transport>,
    clock: Arc<dyn Clock>,
    limiter: Limiter,
}

impl HttpFetcher {
    /// `cache_dir` is `<library>\.launcher\cache\scrape`; `None` disables the cache.
    pub fn new(cache_dir: Option<PathBuf>) -> Result<HttpFetcher, ScrapeError> {
        Ok(Self::with_parts(
            cache_dir,
            Arc::new(ReqwestTransport::new()?),
            Arc::new(SystemClock::new()),
        ))
    }

    pub fn with_parts(
        cache_dir: Option<PathBuf>,
        transport: Arc<dyn Transport>,
        clock: Arc<dyn Clock>,
    ) -> HttpFetcher {
        HttpFetcher {
            cache_dir,
            transport,
            clock,
            limiter: Limiter::new(HOST_INTERVAL_MS),
        }
    }

    fn cache_path(&self, url: &str) -> Option<PathBuf> {
        self.cache_path_key(&cache_key(url))
    }

    fn cache_path_key(&self, key: &str) -> Option<PathBuf> {
        self.cache_dir
            .as_ref()
            .map(|d| d.join(format!("{key}.html")))
    }

    /// Cache file: first line is the final URL, the rest the page. Returns
    /// (text, final URL).
    fn cache_read(&self, url: &str, max: usize) -> Option<(String, String)> {
        let ttl = if is_search_url(url) {
            SEARCH_TTL_SECS
        } else {
            PAGE_TTL_SECS
        };
        self.cache_read_path(self.cache_path(url)?, ttl, max)
    }

    fn cache_read_path(&self, path: PathBuf, ttl: u64, max: usize) -> Option<(String, String)> {
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        let now = self.clock.unix_secs();
        // A file from the future (clock set back) is expired.
        if modified > now || now - modified > ttl {
            return None;
        }
        if meta.len() as usize > max.saturating_add(2048) {
            return None;
        }
        let raw = std::fs::read_to_string(&path).ok()?;
        let (final_url, text) = raw.split_once('\n')?;
        (!is_challenge_page(text)).then(|| (text.to_string(), final_url.to_string()))
    }

    /// Writes atomically (temporary file, then rename); errors are ignored, because the
    /// cache is only a speed-up.
    fn cache_write(&self, url: &str, final_url: &str, text: &str) {
        self.cache_write_key(&cache_key(url), final_url, text);
    }

    fn cache_write_key(&self, key: &str, final_url: &str, text: &str) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let (Some(dir), Some(path)) = (self.cache_dir.as_ref(), self.cache_path_key(key)) else {
            return;
        };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        // Unique temporary name: two threads or processes never write to the same file.
        let tmp = path.with_extension(format!(
            "{}-{}.tmp",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let data = format!("{final_url}\n{text}");
        if std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn request(&self, url: &str, max: usize) -> Result<TransportResponse, ScrapeError> {
        let host = host_of(url).ok_or_else(|| ScrapeError::Network(url.to_string()))?;
        self.limiter.wait(self.clock.as_ref(), &host);
        let resp = self.transport.get(url, max)?;
        Self::check(resp, max, false)
    }

    /// Status check and size limit. `rate_blocks`: HTTP 429 counts as `Blocked`.
    fn check(
        resp: TransportResponse,
        max: usize,
        rate_blocks: bool,
    ) -> Result<TransportResponse, ScrapeError> {
        if !(200..300).contains(&resp.status) {
            // A 503 can also be a verification page.
            if resp.status == 403
                || (rate_blocks && resp.status == 429)
                || is_challenge_page(&String::from_utf8_lossy(&resp.body))
            {
                return Err(ScrapeError::Blocked);
            }
            return Err(match resp.status {
                404 | 410 => ScrapeError::NotFound,
                s => ScrapeError::Network(format!("HTTP {s}")),
            });
        }
        if resp.body.len() > max {
            return Err(ScrapeError::TooLarge);
        }
        Ok(resp)
    }
}

impl Fetcher for HttpFetcher {
    fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError> {
        self.get_text_with_url(url, max).map(|(t, _)| t)
    }

    fn get_text_with_url(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        if let Some(hit) = self.cache_read(url, max) {
            return Ok(hit);
        }
        self.get_text_fresh(url, max)
    }

    /// Always from the network; the result does replace the cache.
    fn get_text_fresh(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        let resp = self.request(url, max)?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        if is_challenge_page(&text) {
            return Err(ScrapeError::Blocked);
        }
        let final_url = if resp.final_url.is_empty() {
            url.to_string()
        } else {
            resp.final_url
        };
        self.cache_write(url, &final_url, &text);
        Ok((text, final_url))
    }

    fn send(&self, req: &Request, max: usize) -> Result<(String, String), ScrapeError> {
        let key = request_cache_key(req);
        if req.cache {
            // Everything except regular pages (searches, POST) goes quickly.
            let ttl = if req.method == "GET" && !is_search_url(&req.url) {
                PAGE_TTL_SECS
            } else {
                SEARCH_TTL_SECS
            };
            if let Some(hit) = self
                .cache_path_key(&key)
                .and_then(|p| self.cache_read_path(p, ttl, max))
            {
                return Ok(hit);
            }
        }
        let host = host_of(&req.url).ok_or_else(|| ScrapeError::Network(req.url.clone()))?;
        self.limiter.wait(self.clock.as_ref(), &host);
        let resp = Self::check(self.transport.send(req, max)?, max, true)?;
        let text = String::from_utf8_lossy(&resp.body).into_owned();
        if is_challenge_page(&text) {
            return Err(ScrapeError::Blocked);
        }
        let final_url = if resp.final_url.is_empty() {
            req.url.clone()
        } else {
            resp.final_url
        };
        if req.cache {
            self.cache_write_key(&key, &final_url, &text);
        }
        Ok((text, final_url))
    }

    fn get_bytes(&self, url: &str, max: usize) -> Result<(Vec<u8>, String), ScrapeError> {
        let resp = self.request(url, max)?;
        let ct = resp
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        Ok((resp.body, ct))
    }
}

#[cfg(test)]
pub(crate) mod fakes {
    use super::*;

    pub struct FakeClock {
        pub now: Mutex<u64>,
        pub unix: Mutex<u64>,
        pub slept: Mutex<Vec<u64>>,
    }

    impl FakeClock {
        pub fn new(unix: u64) -> Arc<FakeClock> {
            Arc::new(FakeClock {
                now: Mutex::new(1_000),
                unix: Mutex::new(unix),
                slept: Mutex::new(Vec::new()),
            })
        }
    }

    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            *self.now.lock().unwrap()
        }
        fn unix_secs(&self) -> u64 {
            *self.unix.lock().unwrap()
        }
        fn sleep_ms(&self, ms: u64) {
            self.slept.lock().unwrap().push(ms);
            *self.now.lock().unwrap() += ms;
        }
    }

    pub struct FakeTransport {
        pub calls: Mutex<Vec<String>>,
        pub requests: Mutex<Vec<Request>>,
        pub status: u16,
        pub content_type: String,
        pub body: Vec<u8>,
        pub final_url: String,
    }

    impl FakeTransport {
        pub fn ok(body: &str) -> Arc<FakeTransport> {
            Arc::new(FakeTransport {
                calls: Mutex::new(Vec::new()),
                requests: Mutex::new(Vec::new()),
                status: 200,
                content_type: "text/html; charset=utf-8".into(),
                body: body.as_bytes().to_vec(),
                final_url: String::new(),
            })
        }
        pub fn status(status: u16, body: &str) -> Arc<FakeTransport> {
            Arc::new(FakeTransport {
                calls: Mutex::new(Vec::new()),
                requests: Mutex::new(Vec::new()),
                status,
                content_type: "text/html".into(),
                body: body.as_bytes().to_vec(),
                final_url: String::new(),
            })
        }
        pub fn count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }

    impl Transport for FakeTransport {
        fn send(&self, req: &Request, max: usize) -> Result<TransportResponse, ScrapeError> {
            self.requests.lock().unwrap().push(req.clone());
            self.get(&req.url, max)
        }

        fn get(&self, url: &str, _max: usize) -> Result<TransportResponse, ScrapeError> {
            self.calls.lock().unwrap().push(url.to_string());
            Ok(TransportResponse {
                status: self.status,
                content_type: self.content_type.clone(),
                body: self.body.clone(),
                final_url: if self.final_url.is_empty() {
                    url.to_string()
                } else {
                    self.final_url.clone()
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::*;
    use super::*;

    /// Start time for a frozen test clock. The cache considers a file newer than the
    /// clock as expired (clock set back); a clock that sits on the truncated second of now
    /// therefore lags once the file is written in the next second (rare flaky test).
    /// A small head start rules that out without touching the TTL checks (days).
    fn frozen_now() -> u64 {
        SystemClock::new().unix_secs() + 60
    }

    fn fetcher(dir: Option<PathBuf>, t: &Arc<FakeTransport>, c: &Arc<FakeClock>) -> HttpFetcher {
        HttpFetcher::with_parts(dir, t.clone(), c.clone())
    }

    #[test]
    fn fnv_is_stable() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(cache_key("a"), "af63dc4c8601ec8c");
    }

    #[test]
    fn limiter_waits_per_host() {
        let t = FakeTransport::ok("<html></html>");
        let c = FakeClock::new(100);
        let f = fetcher(None, &t, &c);
        f.get_text("https://a.test/1", 1000).unwrap();
        assert!(
            c.slept.lock().unwrap().is_empty(),
            "eerste verzoek wacht niet"
        );
        f.get_text("https://a.test/2", 1000).unwrap();
        assert_eq!(*c.slept.lock().unwrap(), [3_000]);
        // Other host: no wait.
        f.get_text("https://b.test/1", 1000).unwrap();
        assert_eq!(c.slept.lock().unwrap().len(), 1);
        // After 1 s of time passing: wait another 2 s.
        *c.now.lock().unwrap() += 1_000;
        f.get_text("https://a.test/3", 1000).unwrap();
        assert_eq!(*c.slept.lock().unwrap(), [3_000, 2_000]);
        // After well over 3 s: no waiting.
        *c.now.lock().unwrap() += 5_000;
        f.get_text("https://a.test/4", 1000).unwrap();
        assert_eq!(c.slept.lock().unwrap().len(), 2);
        // Images count too.
        f.get_bytes("https://a.test/img.png", 1000).unwrap();
        assert_eq!(*c.slept.lock().unwrap().last().unwrap(), 3_000);
    }

    #[test]
    fn prune_cache_removes_only_old_plain_files() {
        let d = tempfile::tempdir().unwrap();
        let old = d.path().join("old.html");
        let new = d.path().join("new.html");
        std::fs::write(&old, "x").unwrap();
        std::fs::write(&new, "x").unwrap();
        std::fs::create_dir(d.path().join("candidates")).unwrap();
        let inner = d.path().join("candidates").join("G.json");
        std::fs::write(&inner, "x").unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(40 * 24 * 3600);
        for p in [&old, &inner] {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        assert_eq!(prune_cache(d.path(), CACHE_PRUNE_SECS), 1);
        assert!(!old.exists());
        assert!(new.exists());
        assert!(inner.exists(), "submappen blijven ongemoeid");
        assert_eq!(prune_cache(&d.path().join("missing"), 1), 0);
    }

    #[test]
    fn cache_hit_skips_network_and_limiter() {
        let dir = tempfile::tempdir().unwrap();
        let t = FakeTransport::ok("<html>hi</html>");
        let c = FakeClock::new(frozen_now());
        let f = fetcher(Some(dir.path().join("cache")), &t, &c);
        assert_eq!(
            f.get_text("https://a.test/p", 1000).unwrap(),
            "<html>hi</html>"
        );
        assert_eq!(
            f.get_text("https://a.test/p", 1000).unwrap(),
            "<html>hi</html>"
        );
        assert_eq!(t.count(), 1);
        assert!(c.slept.lock().unwrap().is_empty());
        let key = cache_key("https://a.test/p");
        assert!(
            dir.path()
                .join("cache")
                .join(format!("{key}.html"))
                .is_file()
        );
    }

    #[test]
    fn fresh_get_bypasses_cache_and_refreshes_it() {
        let dir = tempfile::tempdir().unwrap();
        let t = FakeTransport::ok("<html>v1</html>");
        let c = FakeClock::new(frozen_now());
        let f = fetcher(Some(dir.path().to_path_buf()), &t, &c);
        f.get_text("https://a.test/p", 1000).unwrap();
        assert_eq!(t.count(), 1);
        f.get_text("https://a.test/p", 1000).unwrap();
        assert_eq!(t.count(), 1);
        let (text, _) = f.get_text_fresh("https://a.test/p", 1000).unwrap();
        assert_eq!(text, "<html>v1</html>");
        assert_eq!(t.count(), 2, "vers ophalen slaat de cache over");
        f.get_text("https://a.test/p", 1000).unwrap();
        assert_eq!(t.count(), 2);
    }

    #[test]
    fn cache_ttl_pages_vs_searches() {
        let dir = tempfile::tempdir().unwrap();
        let t = FakeTransport::ok("<html>x</html>");
        let now = frozen_now();
        let c = FakeClock::new(now);
        let f = fetcher(Some(dir.path().to_path_buf()), &t, &c);
        f.get_text("https://a.test/page", 1000).unwrap();
        f.get_text("https://a.test/?s=tame", 1000).unwrap();
        assert_eq!(t.count(), 2);
        // 2 days later: search result expired, page not.
        *c.unix.lock().unwrap() = now + 2 * 24 * 3600;
        f.get_text("https://a.test/page", 1000).unwrap();
        assert_eq!(t.count(), 2);
        f.get_text("https://a.test/?s=tame", 1000).unwrap();
        assert_eq!(t.count(), 3);
        // 8 days later: the page expired too.
        *c.unix.lock().unwrap() = now + 8 * 24 * 3600;
        f.get_text("https://a.test/page", 1000).unwrap();
        assert_eq!(t.count(), 4);
    }

    #[test]
    fn challenge_detected_and_not_cached() {
        let html = include_str!("../../tests/fixtures/scrape/f95zone/challenge.html");
        assert!(is_challenge_page(html));
        let dir = tempfile::tempdir().unwrap();
        let t = FakeTransport::status(200, html);
        let c = FakeClock::new(1);
        let f = fetcher(Some(dir.path().to_path_buf()), &t, &c);
        assert_eq!(
            f.get_text("https://f95zone.to/t", 10_000),
            Err(ScrapeError::Blocked)
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let t403 = FakeTransport::status(403, html);
        let f = fetcher(None, &t403, &c);
        assert_eq!(
            f.get_text("https://f95zone.to/t", 10_000),
            Err(ScrapeError::Blocked)
        );
    }

    #[test]
    fn status_and_size_errors() {
        let c = FakeClock::new(1);
        let f = fetcher(None, &FakeTransport::status(404, ""), &c);
        assert_eq!(
            f.get_text("https://a.test/x", 100),
            Err(ScrapeError::NotFound)
        );
        let f = fetcher(None, &FakeTransport::status(500, ""), &c);
        assert_eq!(
            f.get_text("https://a.test/x", 100),
            Err(ScrapeError::Network("HTTP 500".into()))
        );
        let f = fetcher(None, &FakeTransport::ok(&"x".repeat(101)), &c);
        assert_eq!(
            f.get_text("https://a.test/x", 100),
            Err(ScrapeError::TooLarge)
        );
        assert_eq!(
            f.get_bytes("https://a.test/x", 100),
            Err(ScrapeError::TooLarge)
        );
        assert!(matches!(
            f.get_text("geen url", 100),
            Err(ScrapeError::Network(_))
        ));
    }

    #[test]
    fn bytes_return_content_type() {
        let c = FakeClock::new(1);
        let t = Arc::new(FakeTransport {
            calls: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            status: 200,
            content_type: "Image/PNG; foo=bar".into(),
            body: vec![1, 2, 3],
            final_url: String::new(),
        });
        let f = fetcher(None, &t, &c);
        let (b, ct) = f.get_bytes("https://a.test/i.png", 100).unwrap();
        assert_eq!((b, ct.as_str()), (vec![1, 2, 3], "image/png"));
    }

    /// Clock whose `sleep_ms` blocks until `release` is called.
    struct BlockingClock {
        gate: Mutex<bool>,
        cv: std::sync::Condvar,
        sleeping: Mutex<u32>,
    }

    impl Clock for BlockingClock {
        fn now_ms(&self) -> u64 {
            1_000
        }
        fn unix_secs(&self) -> u64 {
            0
        }
        fn sleep_ms(&self, _ms: u64) {
            *self.sleeping.lock().unwrap() += 1;
            let mut open = self.gate.lock().unwrap();
            while !*open {
                open = self.cv.wait(open).unwrap();
            }
        }
    }

    #[test]
    fn sleeping_for_one_host_does_not_block_another() {
        let clock = Arc::new(BlockingClock {
            gate: Mutex::new(false),
            cv: std::sync::Condvar::new(),
            sleeping: Mutex::new(0),
        });
        let t = FakeTransport::ok("<html></html>");
        let f = Arc::new(HttpFetcher::with_parts(None, t.clone(), clock.clone()));
        f.get_text("https://a.test/1", 1000).unwrap();
        let f2 = f.clone();
        let worker = std::thread::spawn(move || f2.get_text("https://a.test/2", 1000).unwrap());
        // Wait until the second request for a.test is sleeping (and so no longer holds a lock).
        while *clock.sleeping.lock().unwrap() == 0 {
            std::thread::yield_now();
        }
        // Another host gets an answer immediately.
        f.get_text("https://b.test/1", 1000).unwrap();
        assert_eq!(t.count(), 2, "a/2 nog niet uitgevoerd");
        *clock.gate.lock().unwrap() = true;
        clock.cv.notify_all();
        worker.join().unwrap();
        assert_eq!(t.count(), 3);
    }

    #[test]
    fn fetcher_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<HttpFetcher>();
        let _: Option<&dyn Fetcher> = None;
    }

    #[test]
    fn redirect_rules() {
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        let allow = vec!["shared.fastly.steamstatic.com".to_string()];
        let origin = u("https://ryuugames.com/x");
        let ok = |prev: &str, n: usize, next: &str| {
            redirect_allowed(&origin, &u(prev), n, &u(next), &allow)
        };
        assert!(ok(
            "https://ryuugames.com/x",
            1,
            "https://www.ryuugames.com/x"
        ));
        assert!(ok(
            "https://ryuugames.com/x",
            1,
            "https://shared.fastly.steamstatic.com/i.jpg"
        ));
        assert!(!ok("https://ryuugames.com/x", 1, "https://evil.example/x"));
        assert!(!ok(
            "https://ryuugames.com/x",
            1,
            "http://www.ryuugames.com/x"
        ));
        assert!(ok(
            "http://ryuugames.com/x",
            1,
            "https://www.ryuugames.com/x"
        ));
        assert!(!ok("https://ryuugames.com/x", 1, "https://127.0.0.1/x"));
        assert!(!ok("https://ryuugames.com/x", 1, "https://192.168.1.5/x"));
        assert!(!ok("https://ryuugames.com/x", 1, "https://[::1]/x"));
        assert!(!ok("https://ryuugames.com/x", 1, "https://[fd00::1]/x"));
        assert!(!ok(
            "https://ryuugames.com/x",
            1,
            "ftp://www.ryuugames.com/x"
        ));
        assert!(ok(
            "https://ryuugames.com/x",
            5,
            "https://www.ryuugames.com/y"
        ));
        assert!(!ok(
            "https://ryuugames.com/x",
            6,
            "https://www.ryuugames.com/y"
        ));
    }

    #[test]
    fn final_url_is_returned_and_cached() {
        let dir = tempfile::tempdir().unwrap();
        let t = Arc::new(FakeTransport {
            calls: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            status: 200,
            content_type: "text/html".into(),
            body: b"<html>x</html>".to_vec(),
            final_url: "https://www.ryuugames.com/p/".into(),
        });
        let c = FakeClock::new(frozen_now());
        let f = fetcher(Some(dir.path().to_path_buf()), &t, &c);
        let (text, fin) = f
            .get_text_with_url("https://ryuugames.com/p/", 1000)
            .unwrap();
        assert_eq!(
            (text.as_str(), fin.as_str()),
            ("<html>x</html>", "https://www.ryuugames.com/p/")
        );
        let (text, fin) = f
            .get_text_with_url("https://ryuugames.com/p/", 1000)
            .unwrap();
        assert_eq!(
            (text.as_str(), fin.as_str()),
            ("<html>x</html>", "https://www.ryuugames.com/p/")
        );
        assert_eq!(t.count(), 1);
    }

    #[test]
    fn future_cache_file_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let t = FakeTransport::ok("<html>x</html>");
        let now = frozen_now();
        let c = FakeClock::new(now);
        let f = fetcher(Some(dir.path().to_path_buf()), &t, &c);
        f.get_text("https://a.test/p", 1000).unwrap();
        // The clock runs backwards: the file looks like it is from the future.
        *c.unix.lock().unwrap() = now - 3600;
        f.get_text("https://a.test/p", 1000).unwrap();
        assert_eq!(t.count(), 2);
    }

    #[test]
    fn challenge_on_error_status_and_tolerant_title() {
        let c = FakeClock::new(1);
        let page = "<html><head>\n<title lang=\"en\">\n  Just a moment...</title>";
        assert!(is_challenge_page(page));
        assert!(!is_challenge_page(
            "<title>Just a moment of silence</title> <p>"
                .replace("Just a moment of silence", "Welkom")
                .as_str()
        ));
        assert!(!is_challenge_page("<titlefoo>Just a moment</titlefoo>"));
        let f = fetcher(None, &FakeTransport::status(503, page), &c);
        assert_eq!(
            f.get_text("https://a.test/x", 10_000),
            Err(ScrapeError::Blocked)
        );
        let f = fetcher(None, &FakeTransport::status(503, "oeps"), &c);
        assert_eq!(
            f.get_text("https://a.test/x", 10_000),
            Err(ScrapeError::Network("HTTP 503".into()))
        );
    }

    fn post(url: &str, body: Body) -> Request {
        Request {
            method: "POST",
            url: url.into(),
            headers: vec![("Authorization".into(), "Bearer SEKRET-TOKEN".into())],
            cookies: vec![("sid".into(), "abc".into())],
            body,
            secret_headers: vec!["authorization".into()],
            cache: true,
        }
    }

    #[test]
    fn request_key_differs_per_part_and_hides_secrets() {
        let base = post(
            "https://a.test/q",
            Body::Form(vec![("q".into(), "x".into())]),
        );
        let k = request_cache_key(&base);
        assert_eq!(k, request_cache_key(&base.clone()), "stabiel");
        let mut r = base.clone();
        r.body = Body::Form(vec![("q".into(), "y".into())]);
        assert_ne!(k, request_cache_key(&r));
        let mut r = base.clone();
        r.method = "GET";
        assert_ne!(k, request_cache_key(&r));
        let mut r = base.clone();
        r.url = "https://a.test/other".into();
        assert_ne!(k, request_cache_key(&r));
        let mut r = base.clone();
        r.cookies = vec![("sid".into(), "zzz".into())];
        assert_ne!(k, request_cache_key(&r));
        let mut r = base.clone();
        r.headers.push(("X-Pub".into(), "1".into()));
        assert_ne!(k, request_cache_key(&r));
        let mut r = base.clone();
        r.body = Body::Json(serde_json::json!({"a": 1}));
        assert_ne!(k, request_cache_key(&r));
        // A different secret token does not change the key and never appears in it.
        let mut r = base.clone();
        r.headers[0].1 = "Bearer ANDERS".into();
        assert_eq!(k, request_cache_key(&r));
        assert!(!k.contains("SEKRET"));
    }

    #[test]
    fn post_is_cached_per_body_and_never_stores_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let t = FakeTransport::ok("{\"ok\":true}");
        let c = FakeClock::new(frozen_now());
        let f = fetcher(Some(dir.path().to_path_buf()), &t, &c);
        let a = post(
            "https://a.test/q",
            Body::Form(vec![("q".into(), "a".into())]),
        );
        let b = post(
            "https://a.test/q",
            Body::Form(vec![("q".into(), "b".into())]),
        );
        assert_eq!(f.send(&a, 1000).unwrap().0, "{\"ok\":true}");
        f.send(&a, 1000).unwrap();
        assert_eq!(t.count(), 1, "tweede keer uit de cache");
        f.send(&b, 1000).unwrap();
        assert_eq!(t.count(), 2, "andere body is een ander verzoek");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        for e in std::fs::read_dir(dir.path()).unwrap() {
            let name = e
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .into_owned();
            let data = std::fs::read_to_string(e.unwrap().path()).unwrap();
            assert!(!name.contains("SEKRET") && !data.contains("SEKRET"));
        }
        // Without a cache it fetches every time and writes nothing.
        let mut nc = a.clone();
        nc.cache = false;
        let dir2 = tempfile::tempdir().unwrap();
        let f2 = fetcher(Some(dir2.path().to_path_buf()), &t, &c);
        f2.send(&nc, 1000).unwrap();
        f2.send(&nc, 1000).unwrap();
        assert_eq!(t.count(), 4);
        assert_eq!(std::fs::read_dir(dir2.path()).unwrap().count(), 0);
    }

    #[test]
    fn send_passes_request_to_transport_and_limits_per_host() {
        let t = FakeTransport::ok("x");
        let c = FakeClock::new(1);
        let f = fetcher(None, &t, &c);
        let r = post("https://a.test/q", Body::None);
        f.send(&r, 1000).unwrap();
        assert!(c.slept.lock().unwrap().is_empty());
        f.send(&r, 1000).unwrap();
        assert_eq!(*c.slept.lock().unwrap(), [3_000], "ook POST wacht 3 s");
        let seen = t.requests.lock().unwrap();
        assert_eq!(seen[0], r);
    }

    #[test]
    fn send_maps_statuses_and_size() {
        let c = FakeClock::new(1);
        let r = post("https://a.test/q", Body::None);
        let f = fetcher(None, &FakeTransport::status(429, "slow down"), &c);
        assert_eq!(f.send(&r, 100), Err(ScrapeError::Blocked));
        let f = fetcher(None, &FakeTransport::status(404, ""), &c);
        assert_eq!(f.send(&r, 100), Err(ScrapeError::NotFound));
        let f = fetcher(None, &FakeTransport::status(500, ""), &c);
        assert_eq!(
            f.send(&r, 100),
            Err(ScrapeError::Network("HTTP 500".into()))
        );
        let f = fetcher(None, &FakeTransport::ok(&"x".repeat(101)), &c);
        assert_eq!(f.send(&r, 100), Err(ScrapeError::TooLarge));
        let f = fetcher(
            None,
            &FakeTransport::ok("<title>Just a moment...</title>"),
            &c,
        );
        assert_eq!(f.send(&r, 1000), Err(ScrapeError::Blocked));
    }

    #[test]
    fn default_send_is_get_only() {
        struct G;
        impl Fetcher for G {
            fn get_text(&self, url: &str, _: usize) -> Result<String, ScrapeError> {
                Ok(format!("get {url}"))
            }
            fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
                Err(ScrapeError::NotFound)
            }
        }
        let (t, u) = G.send(&Request::get("https://a.test/"), 10).unwrap();
        assert_eq!(
            (t.as_str(), u.as_str()),
            ("get https://a.test/", "https://a.test/")
        );
        assert_eq!(
            G.send(&post("https://a.test/", Body::None), 10),
            Err(ScrapeError::Network("unsupported".into()))
        );
    }

    #[test]
    fn form_body_is_percent_encoded() {
        assert_eq!(
            form_encode(&[("a b".into(), "c&d=é".into())]),
            "a+b=c%26d%3D%C3%A9"
        );
    }

    #[test]
    fn error_display_uses_i18n() {
        let s = ScrapeError::Network("x".into()).to_string();
        assert!(s.contains('x') && !s.starts_with("scrape."));
        assert!(!ScrapeError::Blocked.to_string().starts_with("scrape."));
    }
}
