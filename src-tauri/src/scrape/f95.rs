//! F95Zone (XenForo). Only usable with a logged-in session: searching goes via the
//! JSON of "Latest Updates", the game page is a forum thread. The HTML and JSON are only
//! read in memory (see `webview_fetch`); nothing about the visitor is stored here.

use super::normalize::{
    bracket_groups, clean_version, code_in, display_title, is_version_in_group,
};
use super::{
    Candidate, ScrapeError, ScrapedMeta, Source, absolute, meta_content, push_unique, sel, text_of,
    url_encode, url_on_domain,
};
use scraper::{ElementRef, Html, Node};

pub struct F95;

pub const DOMAIN: &str = "f95zone.to";
const HOSTS: &[&str] = &["attachments.f95zone.to", "preview.f95zone.to", "f95zone.to"];
const ATTACHMENTS: &str = "https://attachments.f95zone.to/";

/// Search URL for a term (also used for the login check).
pub fn search_url_for(query: &str) -> String {
    format!(
        "https://f95zone.to/sam/latest_alpha/latest_data.php?cmd=list&cat=games&search={}&page=1",
        url_encode(query)
    )
}

/// Login state according to the JSON of the search endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginState {
    LoggedIn,
    LoggedOut,
    /// No recognizable JSON (e.g. a verification page).
    Unknown,
}

/// `{"status":"ok",...}` is logged in; an error with "logged in" in the message is not logged in;
/// other errors are unknown.
pub fn login_state(body: &str) -> LoginState {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return LoginState::Unknown;
    };
    match v.get("status").and_then(|s| s.as_str()) {
        Some("ok") => LoginState::LoggedIn,
        Some("error")
            if v.get("msg")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.to_lowercase().contains("logged in")) =>
        {
            LoginState::LoggedOut
        }
        _ => LoginState::Unknown,
    }
}

const ENGINES: &[&str] = &[
    "Unity",
    "Ren'Py",
    "RPGM",
    "Unreal Engine",
    "HTML",
    "Java",
    "Flash",
    "QSP",
    "WebGL",
    "RAGS",
    "Tads",
    "ADRIFT",
    "Wolf RPG",
    "Others",
    "Other",
];

fn engine_name(label: &str) -> Option<String> {
    let l = label.trim();
    ENGINES
        .iter()
        .find(|e| e.eq_ignore_ascii_case(l))
        .map(|e| e.to_string())
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn json_string(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| decode_entities(s.trim()))
        .filter(|s| !s.is_empty())
}

fn thread_id(v: &serde_json::Value) -> Option<u64> {
    let id = v.get("thread_id")?;
    id.as_u64()
        .or_else(|| id.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|&n| n > 0)
}

fn https_only(url: String) -> Option<String> {
    url.starts_with("https://").then_some(url)
}

/// Is `h` an element that does not belong to the title text (label/prefix)?
fn is_prefix_el(e: ElementRef) -> bool {
    e.value()
        .classes()
        .any(|c| matches!(c, "p-title-prefix" | "label" | "label-append" | "labelLink"))
}

/// Title text of the `h1` without the prefix labels ("Unity", "Completed", ...).
fn h1_title(h1: ElementRef) -> String {
    let mut out = String::new();
    for node in h1.descendants() {
        let Node::Text(t) = node.value() else {
            continue;
        };
        let in_prefix = node
            .ancestors()
            .take_while(|a| a.id() != h1.id())
            .filter_map(ElementRef::wrap)
            .any(is_prefix_el);
        if !in_prefix {
            out.push_str(t);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn h1_prefixes(h1: ElementRef) -> Vec<String> {
    h1.select(&sel(".p-title-prefix .label, .label"))
        .map(text_of)
        .filter(|t| !t.is_empty())
        .collect()
}

/// Version and developer from the bracket groups of "Title [v1.0] [Developer]": the last
/// group is the developer, the group before it the version. A single group is a version if it
/// looks like one, otherwise a developer.
fn version_developer(raw: &str) -> (Option<String>, Option<String>) {
    let groups = bracket_groups(raw);
    match groups.as_slice() {
        [] => (None, None),
        [one] => {
            if is_version_in_group(one.trim()) {
                (Some(clean_version(one)), None)
            } else {
                (None, Some(one.trim().to_string()))
            }
        }
        // Only a real version counts; "Final", "Ep.1" etc. come from the `Version` line.
        [.., ver, dev] => (
            Some(ver.trim())
                .filter(|v| is_version_in_group(v))
                .map(clean_version),
            Some(dev.trim().to_string()).filter(|d| !d.is_empty()),
        ),
    }
}

/// The text on the line after `<b>Label</b>:` up to the next `<br>`; links only count if
/// there is no plain text (the name is then itself a link).
fn label_line(scope: ElementRef, label: &str) -> Option<String> {
    let b = scope.select(&sel("b")).find(|b| {
        text_of(*b)
            .trim_end_matches(':')
            .trim()
            .eq_ignore_ascii_case(label)
    })?;
    let mut plain = String::new();
    let mut link = String::new();
    for sib in b.next_siblings() {
        match sib.value() {
            Node::Text(t) => plain.push_str(t),
            Node::Element(e) if e.name() == "br" => break,
            Node::Element(e) if e.name() == "b" => break,
            Node::Element(e) if e.name() == "a" => {
                if let Some(a) = ElementRef::wrap(sib)
                    && link.is_empty()
                {
                    link = text_of(a);
                }
            }
            _ => {}
        }
    }
    let clean = |s: &str| {
        s.trim()
            .trim_start_matches(':')
            .trim()
            .trim_end_matches(['-', '|', ','])
            .trim()
            .to_string()
    };
    let p = clean(&plain);
    let v = if p.is_empty() { clean(&link) } else { p };
    (!v.is_empty()).then_some(v)
}

const KNOWN_LABELS: &[&str] = &[
    "thread updated",
    "release date",
    "developer",
    "censored",
    "version",
    "os",
    "language",
    "genre",
    "other games",
    "changelog",
    "installation",
];

/// Is this `<b>` the label of a line ("Version:", `<b>Version</b>:`), and not just a
/// bold word in the running text?
fn is_label_b(b: ElementRef) -> bool {
    let t = text_of(b);
    if t.ends_with(':') {
        return true;
    }
    let colon_follows = b
        .next_sibling()
        .and_then(|n| n.value().as_text().map(|t| t.trim_start().starts_with(':')))
        .unwrap_or(false);
    colon_follows || KNOWN_LABELS.contains(&t.to_lowercase().as_str())
}

/// Overview text: everything after `<b>Overview</b>` up to the next `<b>`, with `<br>` as line break.
fn overview(scope: ElementRef) -> Option<String> {
    let start = scope.select(&sel("b")).find(|b| {
        text_of(*b)
            .trim_end_matches(':')
            .trim()
            .eq_ignore_ascii_case("overview")
    })?;
    let mut raw = String::new();
    let mut seen = false;
    for node in scope.descendants() {
        if !seen {
            seen = node.id() == start.id();
            continue;
        }
        if node.ancestors().any(|a| a.id() == start.id()) {
            continue;
        }
        match node.value() {
            Node::Text(t) => raw.push_str(t),
            Node::Element(e) if e.name() == "br" => raw.push('\n'),
            Node::Element(e)
                if e.name() == "b" && ElementRef::wrap(node).is_some_and(is_label_b) =>
            {
                break;
            }
            _ => {}
        }
    }
    let raw = raw.replace(['\u{200b}', '\u{feff}', '\r'], "");
    let raw = raw.trim_start().trim_start_matches(':');
    // Trim lines; one or more empty lines become one paragraph separator.
    let mut paras: Vec<String> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    for line in raw.lines() {
        let l = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() {
            if !cur.is_empty() {
                paras.push(cur.join("\n"));
                cur.clear();
            }
        } else {
            cur.push(l);
        }
    }
    if !cur.is_empty() {
        paras.push(cur.join("\n"));
    }
    let out = paras.join("\n\n");
    (!out.is_empty()).then_some(out)
}

impl Source for F95 {
    fn id(&self) -> &'static str {
        "f95"
    }

    fn search_url(&self, query: &str) -> String {
        search_url_for(query)
    }

    fn parse_search(&self, json: &str, _base: &str) -> Vec<Candidate> {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
            return Vec::new();
        };
        if v.get("status").and_then(|s| s.as_str()) != Some("ok") {
            return Vec::new();
        }
        let Some(items) = v.pointer("/msg/data").and_then(|d| d.as_array()) else {
            return Vec::new();
        };
        let mut out: Vec<Candidate> = Vec::new();
        for it in items {
            let (Some(id), Some(title)) = (thread_id(it), json_string(it, "title")) else {
                continue;
            };
            let url = format!("https://{DOMAIN}/threads/{id}/");
            if out.iter().any(|c| c.url == url) {
                continue;
            }
            let developer = json_string(it, "creator");
            let version = json_string(it, "version");
            let mut raw_title = title.clone();
            if let Some(v) = &version {
                raw_title.push_str(&format!(" [{v}]"));
            }
            if let Some(d) = &developer {
                raw_title.push_str(&format!(" [{d}]"));
            }
            out.push(Candidate {
                site: "f95".into(),
                rj_code: code_in(&raw_title),
                title,
                url,
                thumb: json_string(it, "cover").and_then(https_only),
                developer,
                version: version.map(|v| clean_version(&v)),
                raw_title: Some(raw_title),
            });
        }
        out
    }

    fn parse_page(&self, html: &str, url: &str) -> Result<ScrapedMeta, ScrapeError> {
        let doc = Html::parse_document(html);
        let h1 = doc.select(&sel("h1.p-title-value")).next();

        let og_title = meta_content(&doc, "og:title");
        // "Unity - Title [v1] [Dev]": only a known prefix disappears.
        let og_without_engine = og_title.as_deref().map(|t| match t.split_once(" - ") {
            Some((p, rest)) if engine_name(p).is_some() => rest.trim().to_string(),
            _ => t.to_string(),
        });
        let raw_title = h1
            .map(h1_title)
            .filter(|t| !t.is_empty())
            .or(og_without_engine)
            .ok_or_else(|| ScrapeError::Layout("title".into()))?;
        let title = display_title(&raw_title);
        if title.is_empty() {
            return Err(ScrapeError::Layout("title".into()));
        }

        let engine = h1
            .map(h1_prefixes)
            .unwrap_or_default()
            .iter()
            .find_map(|p| engine_name(p))
            .or_else(|| {
                og_title
                    .as_deref()
                    .and_then(|t| t.split_once(" - "))
                    .and_then(|(p, _)| engine_name(p))
            })
            // "Others" says nothing about the engine.
            .filter(|e| !e.starts_with("Other"));

        let post = doc
            .select(&sel("article.message-threadStarterPost .bbWrapper"))
            .next()
            .unwrap_or_else(|| doc.root_element());

        let (t_version, t_developer) = version_developer(&raw_title);
        let version = t_version.or_else(|| label_line(post, "Version").map(|v| clean_version(&v)));
        let developer = t_developer.or_else(|| label_line(post, "Developer"));
        let released = label_line(post, "Release Date");
        let description = overview(post);

        let mut tags = Vec::new();
        for a in doc.select(&sel(".js-tagList a.tagItem")) {
            push_unique(&mut tags, text_of(a));
        }

        let cover = post
            .select(&sel(".bbImageWrapper[data-src]"))
            .filter_map(|w| w.value().attr("data-src"))
            .filter_map(|s| absolute(url, s))
            .find(|s| s.starts_with(ATTACHMENTS))
            .or_else(|| meta_content(&doc, "og:image").and_then(|s| absolute(url, &s)));

        let mut screenshots = Vec::new();
        for a in post.select(&sel("a[href]")) {
            let Some(href) = a.value().attr("href") else {
                continue;
            };
            if href.starts_with(ATTACHMENTS) && Some(href) != cover.as_deref() {
                push_unique(&mut screenshots, href.to_string());
            }
        }

        Ok(ScrapedMeta {
            site: "f95".into(),
            url: url.to_string(),
            title,
            developer,
            version,
            description,
            tags,
            engine,
            cover,
            screenshots,
            released,
            role: super::model::Role::Main,
            ..Default::default()
        })
    }

    fn owns_url(&self, url: &str) -> bool {
        url_on_domain(url, DOMAIN)
            && reqwest::Url::parse(url).is_ok_and(|u| {
                u.scheme() == "https"
                    && matches!(u.host_str(), Some("f95zone.to" | "www.f95zone.to"))
                    && u.path().starts_with("/threads/")
            })
    }

    fn image_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrape::matching::{self, Confidence, Local};

    const LATEST: &str = include_str!("../../tests/fixtures/scrape/f95zone/latest.json");
    const LOGGED_OUT: &str =
        include_str!("../../tests/fixtures/scrape/f95zone/latest_not_logged_in.json");
    const THREAD: &str = include_str!("../../tests/fixtures/scrape/f95zone/thread.html");
    const CHALLENGE: &str = include_str!("../../tests/fixtures/scrape/f95zone/challenge.html");
    const THREAD_URL: &str =
        "https://f95zone.to/threads/tame-it-too-v0-13-0-239-manka-games.223966/";

    #[test]
    fn search_json() {
        let c = F95.parse_search(LATEST, "https://f95zone.to/");
        assert_eq!(c.len(), 6);
        let too = c.iter().find(|c| c.url.ends_with("/223966/")).unwrap();
        assert_eq!(too.site, "f95");
        assert_eq!(too.url, "https://f95zone.to/threads/223966/");
        assert_eq!(too.title, "Tame It Too!");
        assert_eq!(too.developer.as_deref(), Some("Manka Games"));
        assert_eq!(too.version.as_deref(), Some("0.13.0.239"));
        assert_eq!(
            too.raw_title.as_deref(),
            Some("Tame It Too! [v0.13.0.239] [Manka Games]")
        );
        assert_eq!(
            too.thumb.as_deref(),
            Some("https://preview.f95zone.to/2025/07/5037550_library_header_920x430.png")
        );
        // The same title in two threads stays two candidates.
        assert_eq!(c.iter().filter(|c| c.title == "Tame It Too!").count(), 2);
    }

    #[test]
    fn search_logged_out_or_garbage_is_empty() {
        assert!(F95.parse_search(LOGGED_OUT, "").is_empty());
        assert!(F95.parse_search("<html>", "").is_empty());
        assert!(F95.parse_search("", "").is_empty());
        assert!(
            F95.parse_search(r#"{"status":"ok","msg":{"data":[{"title":"x"}]}}"#, "")
                .is_empty()
        );
        let c = F95.parse_search(
            r#"{"status":"ok","msg":{"data":[{"thread_id":"7","title":"A &amp; B","cover":"http://x/y.png"}]}}"#,
            "",
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].title, "A & B");
        assert_eq!(c[0].thumb, None);
        assert_eq!(c[0].version, None);
    }

    #[test]
    fn login_states() {
        assert_eq!(login_state(LATEST), LoginState::LoggedIn);
        assert_eq!(login_state(LOGGED_OUT), LoginState::LoggedOut);
        assert_eq!(login_state(CHALLENGE), LoginState::Unknown);
        assert_eq!(login_state(""), LoginState::Unknown);
        assert_eq!(
            login_state(r#"{"status":"error","msg":"Too many requests"}"#),
            LoginState::Unknown
        );
        assert_eq!(login_state(r#"{"x":1}"#), LoginState::Unknown);
    }

    #[test]
    fn thread_page() {
        let m = F95.parse_page(THREAD, THREAD_URL).unwrap();
        assert_eq!(m.site, "f95");
        assert_eq!(m.title, "Tame It Too!");
        assert_eq!(m.version.as_deref(), Some("0.13.0.239"));
        assert_eq!(m.developer.as_deref(), Some("Manka Games"));
        assert_eq!(m.engine.as_deref(), Some("Unity"));
        assert_eq!(m.released.as_deref(), Some("2026-11-12"));
        assert_eq!(m.tags.len(), 8);
        assert_eq!(m.tags[0], "3d game");
        assert_eq!(
            m.cover.as_deref(),
            Some("https://attachments.f95zone.to/2025/07/5037550_library_header_920x430.png")
        );
        assert_eq!(m.screenshots.len(), 4);
        assert_eq!(
            m.screenshots[0],
            "https://attachments.f95zone.to/2024/09/4030838_1raft.jpg"
        );
        assert!(m.screenshots.iter().all(|s| !s.contains("/thumb/")));
        assert!(!m.screenshots.contains(&m.cover.clone().unwrap()));
        let d = m.description.unwrap();
        assert!(d.starts_with("Tame It Too! is a survival harem breeding game!"));
        // Paragraphs stay, the next label no longer belongs to it.
        assert!(d.contains("\n\nThe story of Lee's adventures"));
        assert!(d.ends_with("full of dangers."));
        assert!(!d.contains("Thread Updated"));
        assert!(!d.contains('\u{200b}'));
    }

    #[test]
    fn page_falls_back_to_label_lines_and_og() {
        let html = r#"<html><head><meta property="og:title" content="Ren'Py - Solo Game">
            <meta property="og:image" content="https://f95zone.to/data/covers/thread/o/1/1.jpg?1"></head>
            <body><article class="message-threadStarterPost"><div class="bbWrapper">
            <b>Developer</b>: <a href="/x">Some Dev</a> - <a>Patreon</a><br>
            <b>Version</b>: Final<br></div></article></body></html>"#;
        let m = F95.parse_page(html, THREAD_URL).unwrap();
        assert_eq!(m.title, "Solo Game");
        assert_eq!(m.engine.as_deref(), Some("Ren'Py"));
        assert_eq!(m.developer.as_deref(), Some("Some Dev"));
        assert_eq!(m.version.as_deref(), Some("Final"));
        assert_eq!(
            m.cover.as_deref(),
            Some("https://f95zone.to/data/covers/thread/o/1/1.jpg?1")
        );
        assert!(m.description.is_none() && m.tags.is_empty() && m.screenshots.is_empty());
    }

    #[test]
    fn broken_layout() {
        assert!(matches!(
            F95.parse_page("<html><body><p>niks</p></body></html>", THREAD_URL),
            Err(ScrapeError::Layout(_))
        ));
        assert!(matches!(
            F95.parse_page(CHALLENGE, THREAD_URL),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn title_with_extra_groups_and_dash() {
        let (v, d) = version_developer("Game [Final] [Dev X]");
        assert_eq!((v.as_deref(), d.as_deref()), (None, Some("Dev X")));
        let (v, d) = version_developer("Game [v1.2] [Dev X]");
        assert_eq!((v.as_deref(), d.as_deref()), (Some("1.2"), Some("Dev X")));
        let (v, d) = version_developer("Game [Dev Only]");
        assert_eq!((v, d.as_deref()), (None, Some("Dev Only")));
        let (v, d) = version_developer("Game");
        assert_eq!((v, d), (None, None));
    }

    #[test]
    fn overview_keeps_bold_words_and_others_engine_is_none() {
        let html = r#"<html><body><h1 class="p-title-value"><span class="p-title-prefix"><a class="labelLink"><span class="label">Others</span></a></span>Game [v1.0] [Dev]</h1>
            <article class="message-threadStarterPost"><div class="bbWrapper">
            <b>Overview</b>:<br>You are a <b>very</b> brave hero.<br><br>Second paragraph.<br>
            <b>Thread Updated</b>: 2026-01-01<br></div></article></body></html>"#;
        let m = F95.parse_page(html, THREAD_URL).unwrap();
        assert_eq!(m.engine, None);
        assert_eq!(
            m.description.as_deref(),
            Some(
                "You are a very brave hero.

Second paragraph."
            )
        );
    }

    #[test]
    fn source_basics() {
        assert_eq!(F95.id(), "f95");
        assert_eq!(
            F95.search_url("Tame It"),
            "https://f95zone.to/sam/latest_alpha/latest_data.php?cmd=list&cat=games&search=Tame%20It&page=1"
        );
        assert!(F95.owns_url("https://f95zone.to/threads/tame-it-too.223966/"));
        assert!(F95.owns_url("https://f95zone.to/threads/223966/"));
        assert!(!F95.owns_url("https://f95zone.to/login/"));
        assert!(!F95.owns_url("https://attachments.f95zone.to/threads/1/"));
        assert!(!F95.owns_url("https://evilf95zone.to/threads/1/"));
        assert!(!F95.owns_url("http://f95zone.to/threads/1/"));
        assert!(F95.image_hosts().contains(&"attachments.f95zone.to"));
    }

    #[test]
    fn fixtures_hold_no_visitor_data() {
        for (name, text) in [
            ("latest", LATEST),
            ("logged_out", LOGGED_OUT),
            ("thread", THREAD),
            ("challenge", CHALLENGE),
        ] {
            for needle in [
                "data-user-id",
                "_xfToken",
                "\"visitor\"",
                "data-csrf",
                "avatar",
            ] {
                assert!(!text.contains(needle), "{name} bevat {needle}");
            }
        }
    }

    #[test]
    fn tame_it_too_is_not_sure_for_tameit2() {
        // Local "TameIt2" versus remote "Tame It Too!" (same version and developer):
        // the user chooses.
        let local = Local {
            title: "TameIt2",
            version: Some("0.13.0.239"),
            developer: Some("Manka Games"),
            rj_code: None,
        };
        let ranked = matching::rank(&local, F95.parse_search(LATEST, ""));
        assert!(!ranked.is_empty());
        assert!(
            ranked.iter().all(|r| r.2 != Confidence::Sure),
            "{:?}",
            ranked
                .iter()
                .map(|r| (&r.0.url, r.1, r.2))
                .collect::<Vec<_>>()
        );
    }
}
