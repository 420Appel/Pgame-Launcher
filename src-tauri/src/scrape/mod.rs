//! Fetches metadata from external sites (HTML pages and images only).
//! Parsers work on saved HTML and are tolerant: a missing element yields an empty
//! field, not a panic.

pub mod apply;
pub mod bangumi;
pub mod dlsite;
pub mod egs;
pub mod f95;
pub mod fanza;
pub mod fetch;
pub mod folder_cache;
pub mod kimochi;
pub mod matching;
pub mod merge;
pub mod model;
pub mod normalize;
pub mod otomi;
pub mod ryuu;
pub mod sgdb;
pub mod util;
pub mod vndb;
pub mod webview_fetch;
pub mod worker;

pub use fetch::{Fetcher, HttpFetcher};
pub use matching::Local;
pub use model::{Candidate, Role, ScrapeError, ScrapedMeta};

use crate::settings::Settings;

use scraper::{ElementRef, Html, Selector};

pub trait Source: Send + Sync {
    fn id(&self) -> &'static str;
    fn search_url(&self, query: &str) -> String;
    /// `base` is the URL the HTML came from (for relative links).
    fn parse_search(&self, html: &str, base: &str) -> Vec<Candidate>;
    /// `ScrapeError::Layout` only if even the title is missing.
    fn parse_page(&self, html: &str, url: &str) -> Result<ScrapedMeta, ScrapeError>;
    fn owns_url(&self, url: &str) -> bool;
    /// Hosts that images may come from.
    fn image_hosts(&self) -> &'static [&'static str];
}

/// General metadata source (phase 6): also for sources with a JSON API, POST or a supplementary role.
/// Each source supplies candidates and metadata; the worker decides what happens with them (roles, `Sure`).
pub trait MetaSource: Send + Sync {
    fn id(&self) -> &'static str;
    fn role(&self) -> Role;
    /// Searches the source for the title of `local`. `Err` only if the search itself failed; no
    /// hits is `Ok(vec![])`.
    fn search(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError>;
    /// Fetches directly via an id or url the game already has (RJ code, VNDB id, ...): a
    /// `Some` is by definition a certain hit. `None` = nothing to start from.
    fn direct(
        &self,
        _local: &Local,
        _ext: &std::collections::BTreeMap<String, String>,
        _f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        None
    }
    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError>;
    fn owns_url(&self, url: &str) -> bool;
    fn image_hosts(&self) -> &'static [&'static str];
    /// One cheap request to see whether the source is usable ("Test" button). Default: a
    /// search; "nothing found" counts as success.
    fn test(&self, f: &dyn Fetcher) -> Result<(), ScrapeError> {
        let local = Local {
            title: "test",
            ..Local::default()
        };
        match self.search(&local, f) {
            Ok(_) | Err(ScrapeError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Adapter: a phase-5 source (GET and HTML only) as a `MetaSource`, without any change in behaviour.
pub struct HtmlSource(pub Box<dyn Source>);

impl MetaSource for HtmlSource {
    fn id(&self) -> &'static str {
        self.0.id()
    }
    fn role(&self) -> Role {
        Role::of_site(self.0.id())
    }
    fn search(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
        let (cands, mut errors) = worker::gather(
            local,
            &worker::queries_for(local.title),
            f,
            std::slice::from_ref(&self.0),
            true,
        );
        match errors.pop() {
            Some((_, e)) if cands.is_empty() => Err(e),
            _ => Ok(cands),
        }
    }
    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let (html, url) = f.get_text_with_url(&c.url, fetch::MAX_PAGE_BYTES)?;
        if !self.0.owns_url(&url) {
            return Err(ScrapeError::Network(crate::i18n::tr(
                "scrape.redirect_foreign",
                &[],
            )));
        }
        self.0.parse_page(&html, &url)
    }
    fn owns_url(&self, url: &str) -> bool {
        self.0.owns_url(url)
    }
    fn image_hosts(&self) -> &'static [&'static str] {
        self.0.image_hosts()
    }
}

/// All usable sources, regardless of whether the user enabled or disabled them (for manual search and
/// the test button). An unusable source (e.g. SteamGridDB without a key) is simply missing: no
/// error message. A new source is added with one line at the indicated spot.
pub fn registry_all(settings: &Settings) -> Vec<Box<dyn MetaSource>> {
    let mut v: Vec<Box<dyn MetaSource>> = worker::all_sources()
        .into_iter()
        .map(|s| Box::new(HtmlSource(s)) as Box<dyn MetaSource>)
        .collect();
    v.push(Box::new(dlsite::Dlsite::new()));
    v.push(Box::new(vndb::Vndb::new(settings.vndb_ero_tags)));
    v.push(Box::new(egs::Egs));
    v.push(Box::new(fanza::Fanza::new()));
    // Bangumi also works without a token; the token (if set) is only sent as a secret header.
    v.push(Box::new(bangumi::Bangumi::new(
        settings.bangumi_token.clone(),
    )));
    // New sources: one line per source here, e.g. `v.push(Box::new(vndb::Vndb));`
    // SteamGridDB only with a (non-empty) key: without a key the source is unusable and
    // is simply missing.
    if let Some(key) = settings
        .sgdb_api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        v.push(Box::new(sgdb::Sgdb::new(key)));
    }
    v.sort_by_key(|s| worker::preference(s.id()));
    v
}

/// The enabled, usable sources in order of preference (F95Zone follows `f95Enabled`).
pub fn registry(settings: &Settings) -> Vec<Box<dyn MetaSource>> {
    let mut v = registry_all(settings);
    v.retain(|s| settings.source_enabled(s.id()));
    v
}

/// The sites with an open (anonymous) page.
pub fn open_sources() -> Vec<Box<dyn Source>> {
    vec![
        Box::new(otomi::Otomi),
        Box::new(ryuu::Ryuu),
        Box::new(kimochi::Kimochi),
    ]
}

/// Percent-encoding of a search term (UTF-8, space as `%20`).
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Host of `url` in lowercase.
pub fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
}

/// Is `url` http(s) with `domain` or a subdomain of it as host?
pub fn url_on_domain(url: &str, domain: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    u.host_str().is_some_and(|h| {
        let h = h.to_lowercase();
        h == domain || h.ends_with(&format!(".{domain}"))
    })
}

// --- helper functions for the parsers ---

pub(crate) fn sel(css: &str) -> Selector {
    Selector::parse(css).expect("vaste selector is geldig")
}

pub(crate) fn text_of(el: ElementRef) -> String {
    el.text()
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Turns `href` into an absolute http(s) URL relative to `base`.
pub(crate) fn absolute(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let base = reqwest::Url::parse(base).ok()?;
    let u = base.join(href).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.to_string())
}

pub(crate) fn meta_content(doc: &Html, property: &str) -> Option<String> {
    let s = sel(&format!(r#"meta[property="{property}"]"#));
    doc.select(&s)
        .next()
        .and_then(|m| m.value().attr("content"))
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
}

fn is_placeholder(src: &str) -> bool {
    let l = src.to_lowercase();
    l.starts_with("data:")
        || l.contains("blank.gif")
        || l.contains("placeholder")
        || l.contains("lazy")
        || l.contains("pixel.gif")
}

/// Image URL of an `img`; with a placeholder in `src`, `data-src` takes precedence.
pub(crate) fn img_src<'a>(img: ElementRef<'a>) -> Option<&'a str> {
    let v = img.value();
    let lazy = || {
        v.attr("data-src")
            .or_else(|| v.attr("data-lazy-src"))
            .filter(|s| !s.trim().is_empty())
    };
    match v.attr("src").filter(|s| !s.trim().is_empty()) {
        Some(src) if !is_placeholder(src) => Some(src),
        Some(src) => lazy().or(Some(src).filter(|s| !s.starts_with("data:"))),
        None => lazy(),
    }
}

/// The first element with selector `outer` that contains an `inner` (e.g. the main article).
pub(crate) fn scope_containing<'a>(
    doc: &'a Html,
    outer: &str,
    inner: &str,
) -> Option<ElementRef<'a>> {
    let inner = sel(inner);
    doc.select(&sel(outer))
        .find(|o| o.select(&inner).next().is_some())
}

pub(crate) fn push_unique(list: &mut Vec<String>, item: String) {
    if !item.is_empty() && !list.contains(&item) {
        list.push(item);
    }
}

/// Searches blocks without block children (`li`, `p`, `div`) for a line `Label: value` or
/// `Label : value` (case-insensitive) and returns the value.
pub(crate) fn labeled_value(scope: ElementRef, label: &str) -> Option<String> {
    let blocks = sel("li, p, div");
    let label = label.to_lowercase();
    for el in scope.select(&blocks) {
        let has_block_child = el.children().any(|c| {
            c.value()
                .as_element()
                .is_some_and(|e| matches!(e.name(), "div" | "p" | "li" | "ul" | "ol"))
        });
        if has_block_child {
            continue;
        }
        let t = text_of(el);
        let Some(colon) = t.find(':') else { continue };
        if t[..colon].trim().to_lowercase() == label {
            let value = t[colon + 1..].trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// First non-empty text of a selector.
pub(crate) fn first_text(doc: &Html, css: &str) -> Option<String> {
    let s = sel(css);
    doc.select(&s).map(text_of).find(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_helpers() {
        assert_eq!(
            url_encode("Monster Girl & ü"),
            "Monster%20Girl%20%26%20%C3%BC"
        );
        assert!(url_on_domain(
            "https://www.ryuugames.com/x",
            "ryuugames.com"
        ));
        assert!(url_on_domain("https://ryuugames.com/x", "ryuugames.com"));
        assert!(!url_on_domain(
            "https://evilryuugames.com/x",
            "ryuugames.com"
        ));
        assert!(!url_on_domain("ftp://ryuugames.com/x", "ryuugames.com"));
        assert!(!url_on_domain("nonsense", "ryuugames.com"));
        assert_eq!(
            absolute("https://a.test/x/y", "/z").as_deref(),
            Some("https://a.test/z")
        );
        assert_eq!(absolute("https://a.test/", "javascript:void(0)"), None);
    }

    #[test]
    fn labeled_value_variants() {
        let doc = Html::parse_fragment(
            "<div><div>Developer : Ruhut Soft</div><ul><li>Version: <a>1.2</a></li></ul></div>",
        );
        let root = doc.root_element();
        assert_eq!(
            labeled_value(root, "Developer").as_deref(),
            Some("Ruhut Soft")
        );
        assert_eq!(labeled_value(root, "version").as_deref(), Some("1.2"));
        assert_eq!(labeled_value(root, "Publisher"), None);
    }

    #[test]
    fn labeled_value_unicode_is_safe() {
        let doc = Html::parse_fragment(
            "<div><p>İİİ Ünïcode: x</p><p>Developer：全角</p><p>Developer: 作者</p></div>",
        );
        assert_eq!(
            labeled_value(doc.root_element(), "Developer").as_deref(),
            Some("作者")
        );
    }

    #[test]
    fn img_src_prefers_lazy_over_placeholder() {
        let doc = Html::parse_fragment(
            r#"<img id="a" src="data:image/gif;base64,xx" data-src="https://a.test/1.png">
               <img id="b" src="https://a.test/blank.gif" data-lazy-src="https://a.test/2.png">
               <img id="c" src="https://a.test/3.png" data-src="https://a.test/x.png">
               <img id="d" data-src="https://a.test/4.png">
               <img id="e" src="data:image/gif;base64,xx">"#,
        );
        let get = |id: &str| {
            let s = sel(&format!("#{id}"));
            doc.select(&s).next().and_then(img_src).map(str::to_string)
        };
        assert_eq!(get("a").as_deref(), Some("https://a.test/1.png"));
        assert_eq!(get("b").as_deref(), Some("https://a.test/2.png"));
        assert_eq!(get("c").as_deref(), Some("https://a.test/3.png"));
        assert_eq!(get("d").as_deref(), Some("https://a.test/4.png"));
        assert_eq!(get("e"), None);
    }
}
