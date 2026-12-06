//! ryuugames.com (WordPress, theme Newspaper/tagDiv; redirects to www.).

use super::normalize::{clean_version, code_in, display_title, is_version_in_group, paren_groups};
use super::{
    Candidate, ScrapeError, ScrapedMeta, Source, absolute, first_text, img_src, labeled_value,
    meta_content, push_unique, sel, text_of, url_encode, url_on_domain,
};
use scraper::Html;

pub struct Ryuu;

const DOMAIN: &str = "ryuugames.com";
const HOSTS: &[&str] = &[
    "ryuugames.com",
    "www.ryuugames.com",
    "shared.fastly.steamstatic.com",
];

/// Last `(...)` group in the title that is a version ("(V26.11.23) (V1.2.1)" gives `1.2.1`).
fn version_from_title(raw: &str) -> Option<String> {
    paren_groups(raw)
        .into_iter()
        .rev()
        .find(|g| !g.contains(' ') && is_version_in_group(g))
        .map(|g| clean_version(&g))
}

impl Source for Ryuu {
    fn id(&self) -> &'static str {
        "ryuu"
    }

    fn search_url(&self, query: &str) -> String {
        format!("https://www.{DOMAIN}/?s={}", url_encode(query))
    }

    fn parse_search(&self, html: &str, base: &str) -> Vec<Candidate> {
        let doc = Html::parse_document(html);
        let card = sel("a.catalog-card[href]");
        let title_sel = sel(".card-title");
        let img = sel("img");
        let mut out: Vec<Candidate> = Vec::new();
        for a in doc.select(&card) {
            let Some(url) = a.value().attr("href").and_then(|h| absolute(base, h)) else {
                continue;
            };
            let raw = a.select(&title_sel).map(text_of).find(|t| !t.is_empty());
            let Some(raw) = raw else { continue };
            let title = display_title(&raw);
            if title.is_empty() || out.iter().any(|c| c.url == url) {
                continue;
            }
            let thumb = a
                .select(&img)
                .filter_map(img_src)
                .find_map(|s| absolute(base, s));
            let rj_code = code_in(&raw);
            let raw_title = Some(raw.clone());
            out.push(Candidate {
                site: "ryuu".into(),
                title,
                url,
                rj_code,
                raw_title,
                thumb,
                developer: None,
                version: version_from_title(&raw),
            });
        }
        out
    }

    fn parse_page(&self, html: &str, url: &str) -> Result<ScrapedMeta, ScrapeError> {
        let doc = Html::parse_document(html);
        let raw_title = first_text(&doc, "h1.entry-title")
            .or_else(|| {
                meta_content(&doc, "og:title")
                    .map(|t| t.trim_end_matches(" - Ryuugames").to_string())
            })
            .ok_or_else(|| ScrapeError::Layout("title".into()))?;
        // "[ENG]" and other bracket groups are dropped.
        let title = display_title(&raw_title);
        if title.is_empty() {
            return Err(ScrapeError::Layout("title".into()));
        }
        let content = doc
            .select(&sel(".td-post-content"))
            .next()
            .unwrap_or_else(|| doc.root_element());

        let developer = labeled_value(content, "Developer");
        let version = labeled_value(content, "Version")
            .map(|v| clean_version(&v))
            .or_else(|| version_from_title(&raw_title));
        let released = labeled_value(content, "Released date")
            .or_else(|| labeled_value(content, "Release date"));

        // Description: running text paragraphs (no label lines, links or empty lines).
        let mut paras: Vec<String> = Vec::new();
        for p in content.select(&sel("p")) {
            let t = text_of(p);
            if t.chars().count() >= 40 && !t.starts_with("http") && !t.contains("Download") {
                paras.push(t);
            }
            if paras.len() == 2 {
                break;
            }
        }
        let description = if paras.is_empty() {
            None
        } else {
            Some(paras.join("\n\n"))
        };

        let mut tags = Vec::new();
        for a in doc.select(&sel("ul.td-tags a")) {
            push_unique(&mut tags, text_of(a));
        }

        let cover = meta_content(&doc, "og:image").and_then(|s| absolute(url, &s));

        let mut screenshots = Vec::new();
        for i in content.select(&sel("img")) {
            let Some(u) = img_src(i).and_then(|s| absolute(url, s)) else {
                continue;
            };
            if u.contains("steamstatic.com") {
                push_unique(&mut screenshots, u);
            }
        }

        Ok(ScrapedMeta {
            site: "ryuu".into(),
            url: url.to_string(),
            title,
            developer,
            version,
            description,
            tags,
            engine: None,
            cover,
            screenshots,
            released,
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

    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/ryuu/search_results.html");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/ryuu/search_empty.html");
    const GAME: &str = include_str!("../../tests/fixtures/scrape/ryuu/game.html");

    #[test]
    fn search_results() {
        let c = Ryuu.parse_search(SEARCH, "https://www.ryuugames.com/?s=monster");
        assert!(c.len() >= 2, "{c:?}");
        assert!(
            c.iter()
                .all(|c| c.url.starts_with("https://") && !c.title.is_empty())
        );
        let crush = &c[0];
        assert_eq!(crush.version.as_deref(), Some("1.2.1"));
        assert_eq!(crush.rj_code.as_deref(), Some("RJ01751752"));
        assert!(crush.title.starts_with("MONSTER CRUSH"));
        assert!(!crush.title.contains("RJ01751752"));
        assert!(
            crush
                .thumb
                .as_deref()
                .is_some_and(|t| t.ends_with("RJ01751752.jpg"))
        );
    }

    #[test]
    fn search_empty() {
        assert!(
            Ryuu.parse_search(EMPTY, "https://www.ryuugames.com/?s=x")
                .is_empty()
        );
        assert!(
            Ryuu.parse_search("", "https://www.ryuugames.com/")
                .is_empty()
        );
    }

    #[test]
    fn game_page() {
        let m = Ryuu
            .parse_page(GAME, "https://www.ryuugames.com/eng-monster-girl-survivor/")
            .unwrap();
        assert_eq!(m.title, "Monster Girl Survivor! Uncensored");
        assert_eq!(m.developer.as_deref(), Some("Ruhut Soft"));
        assert_eq!(m.released.as_deref(), Some("2026-11-07"));
        assert_eq!(
            m.cover.as_deref(),
            Some("https://www.ryuugames.com/wp-content/uploads/2026/11/Monster-Girl-Survivor.jpg")
        );
        assert_eq!(m.tags.len(), 11);
        assert_eq!(m.screenshots.len(), 4);
        assert!(m.screenshots.iter().all(|s| s.contains("steamstatic.com")));
        assert!(m.description.is_some());
    }

    #[test]
    fn broken_layout() {
        assert!(matches!(
            Ryuu.parse_page("<html></html>", "https://www.ryuugames.com/x/"),
            Err(ScrapeError::Layout(_))
        ));
        let m = Ryuu
            .parse_page(
                "<h1 class=\"entry-title\">[ENG] Kaal</h1>",
                "https://www.ryuugames.com/x/",
            )
            .unwrap();
        assert_eq!(m.title, "Kaal");
        assert!(m.tags.is_empty() && m.cover.is_none());
    }

    #[test]
    fn source_basics() {
        assert_eq!(Ryuu.id(), "ryuu");
        assert_eq!(Ryuu.search_url("a b"), "https://www.ryuugames.com/?s=a%20b");
        assert!(Ryuu.owns_url("https://www.ryuugames.com/x"));
        assert!(Ryuu.owns_url("https://ryuugames.com/x"));
        assert!(!Ryuu.owns_url("https://otomi-games.com/x"));
        assert!(Ryuu.image_hosts().contains(&"www.ryuugames.com"));
    }
}
