//! Tauri commands for F95Zone: login window, status and on/off. The username is never read, stored,
//! shown or logged; the status is only logged in or not.

use crate::commands::{SharedState, blocking, update_settings};
use crate::i18n::tr;
use crate::scrape::ScrapeError;
use crate::scrape::f95::{self, LoginState};
use crate::scrape::webview_fetch::{LOGIN_LABEL, LOGIN_URL, is_f95_page_url};
use crate::scrape::worker::code_msg;
use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

/// Search query for the login check (one row is enough).
const STATUS_URL: &str = "https://f95zone.to/sam/latest_alpha/latest_data.php?cmd=list&cat=games&search=test&page=1&rows=1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct F95Status {
    pub logged_in: bool,
    /// Does the launcher use F95Zone for metadata?
    pub enabled: bool,
}

/// Logged in according to the response of the search query. Logged out is not an error;
/// verification, network errors and unreadable responses are.
pub fn logged_in_from(res: Result<String, ScrapeError>) -> Result<bool, ScrapeError> {
    match res {
        Ok(body) => match f95::login_state(&body) {
            LoginState::LoggedIn => Ok(true),
            LoginState::LoggedOut => Ok(false),
            LoginState::Unknown => Err(ScrapeError::Network(tr("scrape.f95_unavailable", &[]))),
        },
        Err(ScrapeError::LoginRequired) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Error message for the user; for verification it points to the F95 window.
fn status_error(e: &ScrapeError) -> String {
    match e {
        ScrapeError::Blocked => tr("scrape.f95_verify", &[]),
        e => code_msg(e),
    }
}

/// May the login window navigate to this URL? Only https on f95zone.to (and subdomains) and the
/// Cloudflare verification.
pub fn navigation_allowed(url: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    is_f95_page_url(url)
        || crate::scrape::url_on_domain(url, "f95zone.to") && url.starts_with("https://")
        || crate::scrape::url_on_domain(url, "cloudflare.com") && url.starts_with("https://")
}

/// Opens (or shows) the visible F95 login window. The user logs in there themselves; the password
/// never reaches the launcher.
#[tauri::command]
pub async fn f95_login_open(app: AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(LOGIN_LABEL) {
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let url = LOGIN_URL
        .parse()
        .map_err(|_| tr("scrape.f95_unavailable", &[]))?;
    let mut builder = WebviewWindowBuilder::new(&app, LOGIN_LABEL, WebviewUrl::External(url));
    if let Some(dir) = crate::paths::current().and_then(|r| r.webview_dir.clone()) {
        builder = builder.data_directory(dir);
    }
    builder
        .title(tr("f95.login_title", &[]))
        .inner_size(1000.0, 800.0)
        .on_navigation(|u| navigation_allowed(u.as_str()))
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .build()
        .map(|_| ())
        .map_err(|_| tr("scrape.f95_unavailable", &[]))
}

/// Checks whether the session is logged in. `enable` (after logging in) turns F95 on right away if
/// it is.
#[tauri::command]
pub async fn f95_status(state: State<'_, SharedState>, enable: bool) -> Result<F95Status, String> {
    blocking(&state, move |s| {
        let fetcher = s
            .meta
            .f95_fetcher()
            .ok_or_else(|| tr("scrape.f95_unavailable", &[]))?;
        let logged_in = logged_in_from(fetcher.get_text(STATUS_URL, 1024 * 1024))
            .map_err(|e| status_error(&e))?;
        let st = if logged_in && enable {
            update_settings(s, |st| st.f95_enabled = true)
        } else {
            Ok(crate::settings::load(&s.settings_dir))
        }
        .map_err(|e| e.to_string())?;
        // On every successful check while F95 is on (so also for those who had already turned F95
        // on): once per library, all games without an F95 link still get an F95 search round (F95
        // only, calmly via the queue). An error (e.g. read-only) is not an error here.
        if logged_in && st.f95_enabled {
            let _ = crate::scrape::worker::f95_backfill_once(s);
        }
        Ok(F95Status {
            logged_in,
            enabled: st.f95_enabled,
        })
    })
    .await
}

/// "Turn F95 off" / back on: only determines whether F95Zone is searched.
#[tauri::command]
pub async fn f95_set_enabled(state: State<'_, SharedState>, enabled: bool) -> Result<(), String> {
    blocking(&state, move |s| {
        update_settings(s, |st| st.f95_enabled = enabled)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATEST: &str = include_str!("../tests/fixtures/scrape/f95zone/latest.json");
    const OUT: &str = include_str!("../tests/fixtures/scrape/f95zone/latest_not_logged_in.json");

    #[test]
    fn status_mapping() {
        assert_eq!(logged_in_from(Ok(LATEST.into())), Ok(true));
        assert_eq!(logged_in_from(Ok(OUT.into())), Ok(false));
        assert_eq!(logged_in_from(Err(ScrapeError::LoginRequired)), Ok(false));
        assert_eq!(
            logged_in_from(Err(ScrapeError::Blocked)),
            Err(ScrapeError::Blocked)
        );
        assert!(logged_in_from(Ok("<html>".into())).is_err());
        assert!(logged_in_from(Err(ScrapeError::NotFound)).is_err());
    }

    #[test]
    fn status_json_has_no_account_fields() {
        let json = serde_json::to_string(&F95Status {
            logged_in: true,
            enabled: false,
        })
        .unwrap();
        assert_eq!(json, r#"{"loggedIn":true,"enabled":false}"#);
    }

    #[test]
    fn login_window_navigation() {
        assert!(navigation_allowed("https://f95zone.to/login/"));
        assert!(navigation_allowed("https://f95zone.to/"));
        assert!(navigation_allowed("https://www.f95zone.to/account/"));
        assert!(navigation_allowed("https://challenges.cloudflare.com/x"));
        assert!(!navigation_allowed("http://f95zone.to/login/"));
        assert!(!navigation_allowed("https://f95zone.to.evil.com/"));
        assert!(!navigation_allowed("https://evil.example/"));
        assert!(!navigation_allowed("file:///c:/x"));
    }
}
