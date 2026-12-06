//! Fetches F95Zone via a hidden WebView2 window that is already on https://f95zone.to and shares the
//! session (cookies) of the F95 login window. `fetch(url, {credentials:'include'})` is executed
//! in that window; the result comes back via WebView2 `ExecuteScript`, so without
//! any Tauri IPC command the external site could call (no capability for these windows).
//!
//! Privacy: what F95 returns is only read in memory; nothing is written or logged
//! here. The logic (script, reading the response, status mapping, routing) lives
//! in pure functions with tests; only `WebviewBackend` touches real windows.

use super::f95::{self, LoginState};
use super::fetch::{Clock, HOST_INTERVAL_MS, Limiter, Request, SystemClock, is_challenge_page};
use super::model::ScrapeError;
use super::util::decode_base64;
use super::{Fetcher, host_of};
use crate::i18n::tr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const FETCH_LABEL: &str = "f95-fetch";
pub const LOGIN_LABEL: &str = "f95-login";
pub const HOME_URL: &str = "https://f95zone.to/";
pub const LOGIN_URL: &str = "https://f95zone.to/login/";
/// Where the hidden window waits: a script-free document on the same origin (no forum
/// scripts, but the session cookies for `fetch`). If in practice that is a verification page,
/// the window falls back to the home page.
pub const PARK_URL: &str = "https://f95zone.to/robots.txt";
const PARK_URLS: [&str; 2] = [PARK_URL, HOME_URL];
const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(250);

/// Raw response of `fetch` in the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    /// URL after redirects.
    pub url: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Fetches one URL in the logged-in session. Replaceable in tests.
pub trait PageBackend: Send + Sync {
    fn fetch(&self, url: &str, max: usize, binary: bool) -> Result<RawResponse, ScrapeError>;
}

/// An https page on f95zone.to itself (where the session cookies apply).
pub fn is_f95_page_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && matches!(u.host_str(), Some("f95zone.to" | "www.f95zone.to"))
    })
}

fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Random key for the result of one request (name of a JS variable).
pub fn new_key() -> String {
    format!("pg_{}", uuid::Uuid::new_v4().simple())
}

/// Script that starts the fetch and stores the result in `window[key]`. Returns `"started"`.
pub fn fetch_script(url: &str, key: &str, max: usize, binary: bool) -> String {
    format!(
        "(function(){{var k={k},u={u},max={max},bin={bin};window[k]=null;\
var done=function(o){{window[k]=o;}};\
fetch(u,{{credentials:'include',cache:'no-store',redirect:'follow'}}).then(function(r){{\
var ct=r.headers.get('content-type')||'';\
if(!bin){{return r.text().then(function(t){{if(t.length>max){{t=t.slice(0,max+1);}}\
done({{status:r.status,url:r.url,ct:ct,text:t}});}});}}\
return r.arrayBuffer().then(function(b){{\
if(b.byteLength>max){{done({{status:r.status,url:r.url,ct:ct,big:true}});return;}}\
var a=new Uint8Array(b),s='',i=0;\
for(;i<a.length;i+=32768){{s+=String.fromCharCode.apply(null,a.subarray(i,i+32768));}}\
done({{status:r.status,url:r.url,ct:ct,b64:btoa(s)}});}});\
}}).catch(function(e){{done({{status:0,url:'',ct:'',text:'',err:String(e&&e.message||e)}});}});\
return 'started';}})()",
        k = js_str(key),
        u = js_str(url),
        bin = binary,
    )
}

/// Script that retrieves the result (and clears it); `null` as long as it is not ready.
pub fn poll_script(key: &str) -> String {
    format!(
        "(function(){{var k={};var v=window[k];if(!v){{return null;}}delete window[k];return v;}})()",
        js_str(key)
    )
}

/// Script that clears any leftover result (after a timeout).
pub fn cleanup_script(key: &str) -> String {
    format!(
        "(function(){{delete window[{}];return true;}})()",
        js_str(key)
    )
}

/// `www.f95zone.to` becomes `f95zone.to`: the session cookies and the window's origin apply
/// only to the bare host.
pub fn normalize_url(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) if u.host_str() == Some("www.f95zone.to") => {
            let _ = u.set_host(Some("f95zone.to"));
            u.to_string()
        }
        _ => url.to_string(),
    }
}

/// Script that returns `true` if the window is on f95zone.to and has finished loading.
pub fn ready_script() -> &'static str {
    "(location.origin==='https://f95zone.to'&&document.readyState==='complete')"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    Pending,
    Done(RawResponse),
}

/// Reads what `ExecuteScript` returned from the poll script (JSON of the JS value).
pub fn decode_poll(raw: &str) -> Result<Poll, ScrapeError> {
    let bad = || ScrapeError::Network(tr("scrape.f95_unavailable", &[]));
    let raw = raw.trim();
    if raw == "null" {
        return Ok(Poll::Pending);
    }
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|_| bad())?;
    let status = v.get("status").and_then(|s| s.as_u64()).ok_or_else(bad)? as u16;
    let str_of = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string()
    };
    if v.get("big").and_then(|b| b.as_bool()) == Some(true) {
        return Err(ScrapeError::TooLarge);
    }
    if status == 0 {
        // Network error in the window; the text contains no account data.
        let err: String = str_of("err").chars().take(120).collect();
        return Err(ScrapeError::Network(err));
    }
    let body = match v.get("b64").and_then(|b| b.as_str()) {
        Some(b) => decode_base64(b).ok_or_else(bad)?,
        None => str_of("text").into_bytes(),
    };
    Ok(Poll::Done(RawResponse {
        status,
        url: str_of("url"),
        content_type: str_of("ct"),
        body,
    }))
}

/// Converts a raw response into (content, final URL) or the appropriate error:
/// not logged in (JSON error or redirect to the login page) takes precedence over a verification page
/// or 403 (Blocked), 404/410 is NotFound.
pub fn map_response(r: RawResponse, max: usize) -> Result<(Vec<u8>, String), ScrapeError> {
    let head = String::from_utf8_lossy(&r.body[..r.body.len().min(16 * 1024)]).into_owned();
    if f95::login_state(&head) == LoginState::LoggedOut {
        return Err(ScrapeError::LoginRequired);
    }
    let login_redirect = reqwest::Url::parse(&r.url).is_ok_and(|u| u.path().starts_with("/login"));
    if login_redirect {
        return Err(ScrapeError::LoginRequired);
    }
    if r.status == 403 || is_challenge_page(&head) {
        return Err(ScrapeError::Blocked);
    }
    match r.status {
        200..=299 => {}
        404 | 410 => return Err(ScrapeError::NotFound),
        s => return Err(ScrapeError::Network(format!("HTTP {s}"))),
    }
    if r.body.len() > max {
        return Err(ScrapeError::TooLarge);
    }
    Ok((r.body, r.url))
}

/// The fetcher for F95Zone: limits to one request per 3 s for `f95zone.to` and leaves the rest
/// to the backend. No cache.
pub struct WebviewFetcher {
    backend: Arc<dyn PageBackend>,
    limiter: Limiter,
    clock: Arc<dyn Clock>,
}

impl WebviewFetcher {
    pub fn new(app: tauri::AppHandle) -> WebviewFetcher {
        Self::with_parts(
            Arc::new(WebviewBackend::new(app)),
            Arc::new(SystemClock::new()),
        )
    }

    pub fn with_parts(backend: Arc<dyn PageBackend>, clock: Arc<dyn Clock>) -> WebviewFetcher {
        WebviewFetcher {
            backend,
            limiter: Limiter::new(HOST_INTERVAL_MS),
            clock,
        }
    }

    fn get(&self, url: &str, max: usize, binary: bool) -> Result<(Vec<u8>, RawMeta), ScrapeError> {
        if !is_f95_page_url(url) {
            return Err(ScrapeError::Network(tr("scrape.f95_unavailable", &[])));
        }
        let url = normalize_url(url);
        self.limiter.wait(self.clock.as_ref(), "f95zone.to");
        let raw = self.backend.fetch(&url, max, binary)?;
        let ct = raw.content_type.clone();
        let (body, final_url) = map_response(raw, max)?;
        Ok((body, RawMeta { final_url, ct }))
    }
}

struct RawMeta {
    final_url: String,
    ct: String,
}

impl Fetcher for WebviewFetcher {
    fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError> {
        self.get_text_with_url(url, max).map(|(t, _)| t)
    }

    fn get_text_with_url(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        let (body, meta) = self.get(url, max, false)?;
        Ok((String::from_utf8_lossy(&body).into_owned(), meta.final_url))
    }

    fn get_bytes(&self, url: &str, max: usize) -> Result<(Vec<u8>, String), ScrapeError> {
        let (body, meta) = self.get(url, max, true)?;
        let ct = meta
            .ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        Ok((body, ct))
    }
}

/// Routes pages of f95zone.to to the F95 fetcher and everything else (other sites, the
/// image hosts `attachments.`/`preview.f95zone.to`) to the regular HTTP fetcher, which does
/// have a cache. Without an F95 fetcher (not started yet) f95zone.to gives an error.
pub struct F95Router {
    http: Arc<dyn Fetcher>,
    f95: Arc<Mutex<Option<Arc<dyn Fetcher>>>>,
}

impl F95Router {
    pub fn new(http: Arc<dyn Fetcher>, f95: Arc<Mutex<Option<Arc<dyn Fetcher>>>>) -> F95Router {
        F95Router { http, f95 }
    }

    /// `Ok(None)` = this URL belongs to the HTTP fetcher.
    fn f95_for(&self, url: &str) -> Result<Option<Arc<dyn Fetcher>>, ScrapeError> {
        if host_of(url)
            .as_deref()
            .is_none_or(|h| h != "f95zone.to" && h != "www.f95zone.to")
        {
            return Ok(None);
        }
        self.f95
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .map(Some)
            .ok_or_else(|| ScrapeError::Network(tr("scrape.f95_unavailable", &[])))
    }
}

impl Fetcher for F95Router {
    fn get_text(&self, url: &str, max: usize) -> Result<String, ScrapeError> {
        match self.f95_for(url)? {
            Some(f) => f.get_text(url, max),
            None => self.http.get_text(url, max),
        }
    }

    fn get_text_with_url(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        match self.f95_for(url)? {
            Some(f) => f.get_text_with_url(url, max),
            None => self.http.get_text_with_url(url, max),
        }
    }

    fn get_text_fresh(&self, url: &str, max: usize) -> Result<(String, String), ScrapeError> {
        match self.f95_for(url)? {
            Some(f) => f.get_text_fresh(url, max),
            None => self.http.get_text_fresh(url, max),
        }
    }

    fn send(&self, req: &Request, max: usize) -> Result<(String, String), ScrapeError> {
        match self.f95_for(&req.url)? {
            Some(f) => f.send(req, max),
            None => self.http.send(req, max),
        }
    }

    fn get_bytes(&self, url: &str, max: usize) -> Result<(Vec<u8>, String), ScrapeError> {
        match self.f95_for(url)? {
            Some(f) => f.get_bytes(url, max),
            None => self.http.get_bytes(url, max),
        }
    }
}

// --- the real window ---

/// Runs scripts in the hidden window `f95-fetch` (one request at a time). The window
/// is only created at the first request, may only navigate within f95zone.to, opens no
/// new windows and is closed after an error or timeout and recreated later.
pub struct WebviewBackend {
    app: tauri::AppHandle,
    gate: Mutex<()>,
    /// Index in `PARK_URLS`.
    park: Mutex<usize>,
}

impl WebviewBackend {
    pub fn new(app: tauri::AppHandle) -> WebviewBackend {
        WebviewBackend {
            app,
            gate: Mutex::new(()),
            park: Mutex::new(0),
        }
    }

    fn park_index(&self) -> usize {
        *self.park.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn window(&self) -> Result<tauri::WebviewWindow, ScrapeError> {
        use tauri::webview::NewWindowResponse;
        use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
        if let Some(w) = self.app.get_webview_window(FETCH_LABEL) {
            return Ok(w);
        }
        let url = PARK_URLS[self.park_index()]
            .parse()
            .map_err(|_| unavailable())?;
        let mut builder =
            WebviewWindowBuilder::new(&self.app, FETCH_LABEL, WebviewUrl::External(url));
        if let Some(dir) = crate::paths::current().and_then(|r| r.webview_dir.clone()) {
            builder = builder.data_directory(dir);
        }
        builder
            .title("F95Zone")
            .visible(false)
            .focused(false)
            .skip_taskbar(true)
            .inner_size(900.0, 700.0)
            .on_navigation(|u| is_f95_page_url(u.as_str()))
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .build()
            .map_err(|_| unavailable())
    }

    /// Closes the window; the next request creates a new one.
    fn close_window(&self) {
        use tauri::Manager;
        if let Some(w) = self.app.get_webview_window(FETCH_LABEL) {
            let _ = w.destroy();
        }
    }

    /// One attempt in the current (or a new) window.
    fn attempt(&self, url: &str, max: usize, binary: bool) -> Result<RawResponse, ScrapeError> {
        let deadline = Instant::now() + TIMEOUT;
        let win = self.window()?;
        Self::wait_ready(&win, deadline)?;
        let key = new_key();
        Self::exec(
            &win,
            &fetch_script(url, &key, max, binary),
            deadline.saturating_duration_since(Instant::now()),
        )?;
        let poll = poll_script(&key);
        loop {
            std::thread::sleep(POLL);
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Best effort: a late result must not linger.
                let _ = Self::exec(&win, &cleanup_script(&key), Duration::from_secs(2));
                return Err(timeout());
            }
            match decode_poll(&Self::exec(&win, &poll, left)?)? {
                Poll::Pending => {}
                Poll::Done(r) => return Ok(r),
            }
        }
    }

    /// Runs `js` and returns the JSON text of the result.
    fn exec(win: &tauri::WebviewWindow, js: &str, wait: Duration) -> Result<String, ScrapeError> {
        use webview2_com::{CoTaskMemPWSTR, ExecuteScriptCompletedHandler};
        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        let script = js.to_string();
        let tx_fail = tx.clone();
        win.with_webview(move |pv| {
            let started = unsafe {
                (|| {
                    let core = pv.controller().CoreWebView2()?;
                    let wide = CoTaskMemPWSTR::from(script.as_str());
                    let handler = ExecuteScriptCompletedHandler::create(Box::new(
                        move |res, json: String| {
                            let _ = tx.send(res.ok().map(|_| json));
                            Ok(())
                        },
                    ));
                    core.ExecuteScript(*wide.as_ref().as_pcwstr(), &handler)
                })()
            };
            if started.is_err() {
                let _ = tx_fail.send(None);
            }
        })
        .map_err(|_| unavailable())?;
        match rx.recv_timeout(wait) {
            Ok(Some(json)) => Ok(json),
            _ => Err(unavailable()),
        }
    }

    fn wait_ready(win: &tauri::WebviewWindow, deadline: Instant) -> Result<(), ScrapeError> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timeout());
            }
            if Self::exec(win, ready_script(), left)?.trim() == "true" {
                return Ok(());
            }
            std::thread::sleep(POLL);
        }
    }
}

fn unavailable() -> ScrapeError {
    ScrapeError::Network(tr("scrape.f95_unavailable", &[]))
}

fn timeout() -> ScrapeError {
    ScrapeError::Network(tr("scrape.f95_timeout", &[]))
}

impl PageBackend for WebviewBackend {
    fn fetch(&self, url: &str, max: usize, binary: bool) -> Result<RawResponse, ScrapeError> {
        if !is_f95_page_url(url) {
            return Err(unavailable());
        }
        let _one_at_a_time = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        for _ in 0..2 {
            match self.attempt(url, max, binary) {
                Ok(raw) => {
                    let head = String::from_utf8_lossy(&raw.body[..raw.body.len().min(16 * 1024)])
                        .into_owned();
                    if is_challenge_page(&head) && self.park_index() == 0 {
                        // The parking page itself asks for verification: again on the home page.
                        *self.park.lock().unwrap_or_else(|p| p.into_inner()) = 1;
                        self.close_window();
                        continue;
                    }
                    return Ok(raw);
                }
                Err(e) => {
                    if e == unavailable() || e == timeout() {
                        self.close_window();
                    }
                    return Err(e);
                }
            }
        }
        Err(unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrape::fetch::fakes::FakeClock;

    fn raw(status: u16, url: &str, body: &str) -> RawResponse {
        RawResponse {
            status,
            url: url.into(),
            content_type: "text/html".into(),
            body: body.as_bytes().to_vec(),
        }
    }

    const LOGGED_OUT: &str =
        include_str!("../../tests/fixtures/scrape/f95zone/latest_not_logged_in.json");
    const CHALLENGE: &str = include_str!("../../tests/fixtures/scrape/f95zone/challenge.html");
    const LATEST: &str = include_str!("../../tests/fixtures/scrape/f95zone/latest.json");

    #[test]
    fn page_urls() {
        assert!(is_f95_page_url("https://f95zone.to/threads/1/"));
        assert!(is_f95_page_url("https://www.f95zone.to/x"));
        assert!(!is_f95_page_url("http://f95zone.to/x"));
        assert!(!is_f95_page_url("https://attachments.f95zone.to/x.png"));
        assert!(!is_f95_page_url("https://f95zone.to.evil.com/x"));
        assert!(!is_f95_page_url("https://user:pw@f95zone.to/x"));
        assert!(!is_f95_page_url("javascript:alert(1)"));
    }

    #[test]
    fn scripts_embed_values_as_json_strings() {
        let s = fetch_script("https://f95zone.to/a?b=\"c\"", "pg_x", 100, false);
        assert!(s.contains(r#"k="pg_x""#));
        assert!(s.contains(r#"u="https://f95zone.to/a?b=\"c\"""#));
        assert!(s.contains("credentials:'include'"));
        assert!(s.contains("bin=false"));
        assert!(poll_script("pg_x").contains(r#"var k="pg_x""#));
        let k = new_key();
        assert!(k.starts_with("pg_") && k.len() > 20);
        assert_ne!(k, new_key());
    }

    #[test]
    fn www_is_normalised_and_scripts_are_hardened() {
        assert_eq!(
            normalize_url("https://www.f95zone.to/threads/1/?a=b"),
            "https://f95zone.to/threads/1/?a=b"
        );
        assert_eq!(
            normalize_url("https://f95zone.to/x"),
            "https://f95zone.to/x"
        );
        assert_eq!(normalize_url("nonsense"), "nonsense");
        assert!(fetch_script("https://f95zone.to/", "k", 1, false).contains("cache:'no-store'"));
        assert!(cleanup_script("pg_x").contains(r#"delete window["pg_x"]"#));
        assert!(is_f95_page_url(PARK_URL));
        assert_eq!(PARK_URLS[1], HOME_URL);
    }

    #[test]
    fn fetcher_fetches_normalised_urls() {
        let backend = Arc::new(FakeBackend {
            calls: Mutex::new(Vec::new()),
            reply: Mutex::new(raw(200, "https://f95zone.to/a", LATEST)),
        });
        let f = WebviewFetcher::with_parts(backend.clone(), FakeClock::new(1_000));
        f.get_text("https://www.f95zone.to/a", 1_000_000).unwrap();
        assert_eq!(backend.calls.lock().unwrap()[0].0, "https://f95zone.to/a");
    }

    #[test]
    fn decode_poll_states() {
        assert_eq!(decode_poll("null"), Ok(Poll::Pending));
        let ok = decode_poll(
            r#"{"status":200,"url":"https://f95zone.to/threads/1/","ct":"text/html; charset=utf-8","text":"<html>x</html>"}"#,
        )
        .unwrap();
        let Poll::Done(r) = ok else { panic!() };
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"<html>x</html>");
        assert_eq!(r.url, "https://f95zone.to/threads/1/");
        let bin = decode_poll(r#"{"status":200,"url":"u","ct":"image/png","b64":"AQID"}"#).unwrap();
        let Poll::Done(r) = bin else { panic!() };
        assert_eq!(r.body, vec![1, 2, 3]);
        assert_eq!(
            decode_poll(r#"{"status":200,"url":"u","ct":"image/png","big":true}"#),
            Err(ScrapeError::TooLarge)
        );
        assert!(matches!(
            decode_poll(r#"{"status":0,"err":"TypeError: Failed to fetch"}"#),
            Err(ScrapeError::Network(m)) if m.contains("Failed to fetch")
        ));
        assert!(decode_poll("").is_err());
        assert!(decode_poll("\"str\"").is_err());
        assert!(decode_poll(r#"{"url":"u"}"#).is_err());
    }

    #[test]
    fn base64_decoding() {
        assert_eq!(decode_base64(""), Some(vec![]));
        assert_eq!(decode_base64("Zg=="), Some(b"f".to_vec()));
        assert_eq!(decode_base64("Zm8"), Some(b"fo".to_vec()));
        assert_eq!(decode_base64("Zm9vYg=="), Some(b"foob".to_vec()));
        assert_eq!(decode_base64("Zm9v\nYg=="), Some(b"foob".to_vec()));
        assert_eq!(decode_base64("Zm9v!"), None);
    }

    #[test]
    fn response_mapping() {
        let u = "https://f95zone.to/threads/1/";
        // Logged out takes precedence over 403.
        assert_eq!(
            map_response(raw(403, u, LOGGED_OUT), 1000).unwrap_err(),
            ScrapeError::LoginRequired
        );
        assert_eq!(
            map_response(raw(200, "https://f95zone.to/login/", "<html>"), 1000).unwrap_err(),
            ScrapeError::LoginRequired
        );
        assert_eq!(
            map_response(raw(403, u, CHALLENGE), 1_000_000).unwrap_err(),
            ScrapeError::Blocked
        );
        assert_eq!(
            map_response(raw(503, u, CHALLENGE), 1_000_000).unwrap_err(),
            ScrapeError::Blocked
        );
        assert_eq!(
            map_response(raw(404, u, "x"), 10).unwrap_err(),
            ScrapeError::NotFound
        );
        assert_eq!(
            map_response(raw(500, u, "x"), 10).unwrap_err(),
            ScrapeError::Network("HTTP 500".into())
        );
        assert_eq!(
            map_response(raw(200, u, "0123456789x"), 10).unwrap_err(),
            ScrapeError::TooLarge
        );
        let (body, url) = map_response(raw(200, u, LATEST), 1_000_000).unwrap();
        assert_eq!(url, u);
        assert_eq!(body, LATEST.as_bytes());
    }

    struct FakeBackend {
        calls: Mutex<Vec<(String, bool)>>,
        reply: Mutex<RawResponse>,
    }

    impl PageBackend for FakeBackend {
        fn fetch(&self, url: &str, _: usize, binary: bool) -> Result<RawResponse, ScrapeError> {
            self.calls.lock().unwrap().push((url.to_string(), binary));
            Ok(self.reply.lock().unwrap().clone())
        }
    }

    #[test]
    fn fetcher_limits_to_one_request_per_3s_and_rejects_foreign_hosts() {
        let backend = Arc::new(FakeBackend {
            calls: Mutex::new(Vec::new()),
            reply: Mutex::new(raw(200, "https://f95zone.to/a", LATEST)),
        });
        let clock = FakeClock::new(1_000);
        let f = WebviewFetcher::with_parts(backend.clone(), clock.clone());
        let t0 = clock.now_ms();
        f.get_text("https://f95zone.to/a", 1_000_000).unwrap();
        f.get_text("https://f95zone.to/b", 1_000_000).unwrap();
        assert!(
            clock.now_ms() - t0 >= HOST_INTERVAL_MS,
            "tweede verzoek wacht 3 s"
        );
        assert!(f.get_text("https://example.com/", 100).is_err());
        assert_eq!(backend.calls.lock().unwrap().len(), 2);
    }

    struct Tag(&'static str);
    impl Fetcher for Tag {
        fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
            Ok(self.0.to_string())
        }
        fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            Ok((self.0.as_bytes().to_vec(), "x".into()))
        }
    }

    #[test]
    fn router_sends_pages_to_f95_and_the_rest_to_http() {
        let slot: Arc<Mutex<Option<Arc<dyn Fetcher>>>> = Arc::new(Mutex::new(None));
        let r = F95Router::new(Arc::new(Tag("http")), slot.clone());
        assert_eq!(r.get_text("https://otomi-games.com/x", 10).unwrap(), "http");
        // Image hosts stay with HTTP, even without an F95 fetcher.
        assert_eq!(
            r.get_text("https://attachments.f95zone.to/x.png", 10)
                .unwrap(),
            "http"
        );
        assert!(r.get_text("https://f95zone.to/threads/1/", 10).is_err());
        *slot.lock().unwrap() = Some(Arc::new(Tag("f95")));
        assert_eq!(
            r.get_text("https://f95zone.to/threads/1/", 10).unwrap(),
            "f95"
        );
        assert_eq!(
            r.get_bytes("https://f95zone.to/data/covers/1.jpg", 10)
                .unwrap()
                .0,
            b"f95"
        );
        assert_eq!(
            r.get_bytes("https://preview.f95zone.to/a.png", 10)
                .unwrap()
                .0,
            b"http"
        );
        assert_eq!(
            r.get_text("https://www.ryuugames.com/", 10).unwrap(),
            "http"
        );
    }
}
