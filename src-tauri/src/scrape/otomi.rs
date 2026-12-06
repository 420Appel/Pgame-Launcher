//! otomi-games.com (WordPress, theme clean-grid-pro).

use super::normalize::{bracket_groups, clean_version, code_in, display_title, is_noise_group};
use super::{
    Candidate, ScrapeError, ScrapedMeta, Source, absolute, first_text, img_src, labeled_value,
    meta_content, push_unique, sel, text_of, url_encode, url_on_domain,
};
use scraper::Html;

pub struct Otomi;

const DOMAIN: &str = "otomi-games.com";
const HOSTS: &[&str] = &["otomi-games.com", "img.dlsite.jp", "i.imgur.com"];

/// Developer from the title: last `[...]` group that is not a code/version/status.
fn dev_from_title(title: &str) -> Option<String> {
    bracket_groups(title)
        .into_iter()
        .rev()
        .find(|g| !g.is_empty() && !is_noise_group(g))
}

/// Version from the title: a `[...]` group that is only a version or status (not a code).
fn version_from_title(title: &str) -> Option<String> {
    bracket_groups(title).into_iter().find(|g| {
        let l = g.to_lowercase();
        matches!(l.as_str(), "final" | "ea") || (is_noise_group(g) && !l.starts_with("rj"))
    })
}

impl Source for Otomi {
    fn id(&self) -> &'static str {
        "otomi"
    }

    fn search_url(&self, query: &str) -> String {
        format!("https://{DOMAIN}/?s={}", url_encode(query))
    }

    fn parse_search(&self, html: &str, base: &str) -> Vec<Candidate> {
        let doc = Html::parse_document(html);
        let article = sel("div.clean-grid-grid-post");
        let link = sel("h3.clean-grid-grid-post-title a[href]");
        let img = sel("img");
        let mut out: Vec<Candidate> = Vec::new();
        for art in doc.select(&article) {
            let Some(a) = art.select(&link).next() else {
                continue;
            };
            let Some(url) = a.value().attr("href").and_then(|h| absolute(base, h)) else {
                continue;
            };
            let raw = text_of(a);
            let title = display_title(&raw);
            if title.is_empty() || out.iter().any(|c| c.url == url) {
                continue;
            }
            let thumb = art
                .select(&img)
                .filter_map(img_src)
                .find_map(|s| absolute(base, s));
            let rj_code = code_in(&raw);
            let raw_title = Some(raw.clone());
            out.push(Candidate {
                site: "otomi".into(),
                title,
                url,
                rj_code,
                raw_title,
                thumb,
                developer: dev_from_title(&raw),
                version: version_from_title(&raw),
            });
        }
        out
    }

    fn parse_page(&self, html: &str, url: &str) -> Result<ScrapedMeta, ScrapeError> {
        let doc = Html::parse_document(html);
        let raw_title = first_text(&doc, "h1.entry-title")
            .or_else(|| first_text(&doc, "h1"))
            .or_else(|| meta_content(&doc, "og:title"))
            .ok_or_else(|| ScrapeError::Layout("title".into()))?;
        let title = display_title(&raw_title);
        if title.is_empty() {
            return Err(ScrapeError::Layout("title".into()));
        }
        let content = doc
            .select(&sel(".entry-content"))
            .next()
            .unwrap_or_else(|| doc.root_element());

        let developer = labeled_value(content, "Developer").or_else(|| dev_from_title(&raw_title));
        let version = labeled_value(content, "Version")
            .map(|v| clean_version(&v))
            .or_else(|| version_from_title(&raw_title));
        let released = labeled_value(content, "Release date");

        // Description: paragraphs of the info tab before the properties list.
        let info = doc
            .select(&sel("#tab-info-about-content"))
            .next()
            .unwrap_or(content);
        let mut paras: Vec<String> = Vec::new();
        for p in info.select(&sel("p")) {
            let t = text_of(p);
            if !t.is_empty() {
                paras.push(t);
            }
        }
        let description = if paras.is_empty() {
            meta_content(&doc, "og:description")
        } else {
            Some(paras.join("\n\n"))
        };

        let mut tags = Vec::new();
        let article = super::scope_containing(&doc, "article", ".entry-content")
            .unwrap_or_else(|| doc.root_element());
        for a in article.select(&sel(r#"a[rel~="tag"]"#)) {
            push_unique(&mut tags, text_of(a));
        }

        let cover = meta_content(&doc, "og:image").and_then(|s| absolute(url, &s));

        let shots_scope = doc.select(&sel("#tab-screenshots-content")).next();
        let mut screenshots = Vec::new();
        let imgs = sel("img");
        match shots_scope {
            Some(scope) => {
                for i in scope.select(&imgs) {
                    if let Some(u) = img_src(i).and_then(|s| absolute(url, s)) {
                        push_unique(&mut screenshots, u);
                    }
                }
            }
            None => {
                for i in content.select(&imgs) {
                    if i.value().classes().any(|c| c == "wp-post-image") {
                        continue;
                    }
                    if let Some(u) = img_src(i).and_then(|s| absolute(url, s)) {
                        push_unique(&mut screenshots, u);
                    }
                }
            }
        }

        Ok(ScrapedMeta {
            site: "otomi".into(),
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

    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/otomi/search_results.html");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/otomi/search_empty.html");
    const GAME: &str = include_str!("../../tests/fixtures/scrape/otomi/game.html");

    #[test]
    fn search_results() {
        let c = Otomi.parse_search(SEARCH, "https://otomi-games.com/?s=monster");
        assert!(c.len() >= 3, "{c:?}");
        assert!(
            c.iter()
                .all(|c| c.url.starts_with("https://") && !c.title.is_empty())
        );
        let first = &c[0];
        assert_eq!(first.site, "otomi");
        assert_eq!(first.title, "Monster Girl Town");
        assert_eq!(first.url, "https://otomi-games.com/monster-girl-town/");
        assert_eq!(first.developer.as_deref(), Some("Studio 404"));
        assert!(
            first
                .thumb
                .as_deref()
                .is_some_and(|t| t.starts_with("https://"))
        );
        let ea = c
            .iter()
            .find(|c| c.title == "Tropical Monster Girls")
            .unwrap();
        assert_eq!(ea.version.as_deref(), Some("EA"));
        assert_eq!(ea.developer.as_deref(), Some("Sweet Cakes Games"));
        assert!(
            c.iter()
                .any(|c| c.title == "Monster Girl Town"
                    && c.rj_code.as_deref() == Some("RJ01460421"))
        );
    }

    #[test]
    fn search_empty() {
        assert!(
            Otomi
                .parse_search(EMPTY, "https://otomi-games.com/?s=x")
                .is_empty()
        );
        assert!(
            Otomi
                .parse_search("", "https://otomi-games.com/")
                .is_empty()
        );
    }

    #[test]
    fn game_page() {
        let m = Otomi
            .parse_page(GAME, "https://otomi-games.com/monster-girl-town/")
            .unwrap();
        assert_eq!(m.title, "Monster Girl Town");
        assert_eq!(m.developer.as_deref(), Some("Studio 404"));
        assert_eq!(m.version.as_deref(), Some("Final"));
        assert_eq!(m.released.as_deref(), Some("12 Sep, 2025"));
        assert_eq!(
            m.cover.as_deref(),
            Some("https://otomi-games.com/wp-content/uploads/2025/09/RJ01460421_img_main.webp")
        );
        assert!(!m.tags.is_empty());
        assert_eq!(m.screenshots.len(), 2);
        assert!(
            m.description
                .as_deref()
                .is_some_and(|d| d.contains("モンスター"))
        );
    }

    #[test]
    fn broken_layout() {
        assert!(matches!(
            Otomi.parse_page(
                "<html><body><p>niks</p></body></html>",
                "https://otomi-games.com/x/"
            ),
            Err(ScrapeError::Layout(_))
        ));
        // Title only: all other fields empty.
        let m = Otomi
            .parse_page("<h1>Kaal [Dev]</h1>", "https://otomi-games.com/x/")
            .unwrap();
        assert_eq!(m.title, "Kaal");
        assert_eq!(m.developer.as_deref(), Some("Dev"));
        assert!(m.tags.is_empty() && m.cover.is_none() && m.screenshots.is_empty());
    }

    #[test]
    fn source_basics() {
        assert_eq!(Otomi.id(), "otomi");
        assert_eq!(
            Otomi.search_url("Monster Girl"),
            "https://otomi-games.com/?s=Monster%20Girl"
        );
        assert!(Otomi.owns_url("https://otomi-games.com/x/"));
        assert!(!Otomi.owns_url("https://kimochi.info/x"));
        assert!(Otomi.image_hosts().contains(&"img.dlsite.jp"));
    }
}
