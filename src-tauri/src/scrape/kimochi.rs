//! kimochi.info (WordPress, theme "mochii").

use super::normalize::{clean_version, code_in, display_title};
use super::{
    Candidate, ScrapeError, ScrapedMeta, Source, absolute, first_text, img_src, meta_content,
    push_unique, sel, text_of, url_encode, url_on_domain,
};
use scraper::Html;

pub struct Kimochi;

const DOMAIN: &str = "kimochi.info";
const HOSTS: &[&str] = &["kimochi.info", "blogger.googleusercontent.com"];

impl Source for Kimochi {
    fn id(&self) -> &'static str {
        "kimochi"
    }

    fn search_url(&self, query: &str) -> String {
        format!("https://{DOMAIN}/?s={}", url_encode(query))
    }

    fn parse_search(&self, html: &str, base: &str) -> Vec<Candidate> {
        let doc = Html::parse_document(html);
        let article = sel("article");
        let link = sel("a[href][aria-label]");
        let img = sel("img");
        let badge = sel("div.top-2.left-2");
        let mut out: Vec<Candidate> = Vec::new();
        for art in doc.select(&article) {
            let Some(a) = art.select(&link).next() else {
                continue;
            };
            let Some(url) = a.value().attr("href").and_then(|h| absolute(base, h)) else {
                continue;
            };
            let title = display_title(a.value().attr("aria-label").unwrap_or(""));
            if title.is_empty() || out.iter().any(|c| c.url == url) {
                continue;
            }
            let thumb = art
                .select(&img)
                .filter_map(img_src)
                .find_map(|s| absolute(base, s));
            let version = art
                .select(&badge)
                .map(text_of)
                .find(|t| !t.is_empty())
                .map(|t| clean_version(&t));
            let raw = a.value().attr("aria-label").unwrap_or("");
            let rj_code = code_in(raw);
            let raw_title = Some(raw.to_string());
            out.push(Candidate {
                site: "kimochi".into(),
                title,
                url,
                rj_code,
                raw_title,
                thumb,
                developer: None,
                version,
            });
        }
        out
    }

    fn parse_page(&self, html: &str, url: &str) -> Result<ScrapedMeta, ScrapeError> {
        let doc = Html::parse_document(html);
        let raw_title = first_text(&doc, "h1")
            .or_else(|| {
                meta_content(&doc, "og:title")
                    .map(|t| t.trim_end_matches(" - Kimochi Gaming").to_string())
            })
            .ok_or_else(|| ScrapeError::Layout("title".into()))?;
        let title = display_title(&raw_title);
        if title.is_empty() {
            return Err(ScrapeError::Layout("title".into()));
        }

        let mut tags = Vec::new();
        let main = doc
            .select(&sel("main"))
            .next()
            .unwrap_or_else(|| doc.root_element());
        for a in main.select(&sel(r#"a[href*="/category/"]"#)) {
            push_unique(&mut tags, text_of(a));
        }

        let cover = meta_content(&doc, "og:image").and_then(|s| absolute(url, &s));

        let mut screenshots = Vec::new();
        for i in doc.select(&sel(r#"img[alt^="Gallery image"]"#)) {
            if let Some(u) = img_src(i).and_then(|s| absolute(url, s)) {
                push_unique(&mut screenshots, u);
            }
        }

        // This site's og:description is boilerplate; we skip it.
        Ok(ScrapedMeta {
            site: "kimochi".into(),
            url: url.to_string(),
            title,
            developer: None,
            version: None,
            description: None,
            tags,
            engine: None,
            cover,
            screenshots,
            released: None,
            role: super::model::Role::Main,
            ..Default::default()
        })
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

    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/kimochi/search_results.html");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/kimochi/search_empty.html");
    const GAME: &str = include_str!("../../tests/fixtures/scrape/kimochi/game.html");

    #[test]
    fn search_results() {
        let c = Kimochi.parse_search(SEARCH, "https://kimochi.info/?s=horn");
        assert!(!c.is_empty());
        assert!(
            c.iter()
                .all(|c| c.url.starts_with("https://") && !c.title.is_empty())
        );
        let h = c
            .iter()
            .find(|c| c.title == "Hornies from the Deep")
            .unwrap();
        assert_eq!(h.url, "https://kimochi.info/hornies-from-the-deep");
        assert_eq!(h.version.as_deref(), Some("0.1"));
        assert!(c.iter().any(|c| c.rj_code.is_some()));
        assert!(
            h.thumb
                .as_deref()
                .is_some_and(|t| t.contains("wp-content/uploads"))
        );
    }

    #[test]
    fn search_empty() {
        assert!(
            Kimochi
                .parse_search(EMPTY, "https://kimochi.info/?s=x")
                .is_empty()
        );
        assert!(Kimochi.parse_search("", "https://kimochi.info/").is_empty());
    }

    #[test]
    fn game_page() {
        let m = Kimochi
            .parse_page(GAME, "https://kimochi.info/hornies-from-the-deep")
            .unwrap();
        assert_eq!(m.title, "Hornies from the Deep");
        assert_eq!(
            m.cover.as_deref(),
            Some("https://kimochi.info/wp-content/uploads/2026/11/m-8.png")
        );
        assert!(m.tags.iter().any(|t| t == "Animated"));
        assert_eq!(m.tags.len(), 8);
        assert_eq!(m.screenshots.len(), 5);
        assert!(m.version.is_none() && m.developer.is_none());
    }

    #[test]
    fn broken_layout() {
        assert!(matches!(
            Kimochi.parse_page("<html></html>", "https://kimochi.info/x"),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn source_basics() {
        assert_eq!(Kimochi.id(), "kimochi");
        assert_eq!(Kimochi.search_url("a b"), "https://kimochi.info/?s=a%20b");
        assert!(Kimochi.owns_url("https://kimochi.info/x"));
        assert!(
            Kimochi
                .image_hosts()
                .contains(&"blogger.googleusercontent.com")
        );
    }
}
