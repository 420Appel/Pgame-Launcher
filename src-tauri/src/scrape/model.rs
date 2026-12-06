//! Shared types of the scrapers.

use crate::i18n::tr;
use serde::{Deserialize, Serialize};

/// A search result from a site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub site: String,
    pub title: String,
    pub url: String,
    pub thumb: Option<String>,
    pub developer: Option<String>,
    pub version: Option<String>,
    /// DLsite code (RJ/VJ/RE/BJ) from the raw title, in uppercase.
    pub rj_code: Option<String>,
    /// Raw title from the site, with bracket groups (for comparing variants).
    pub raw_title: Option<String>,
}

/// What a source may do with a game's metadata (spec phase 6 §5.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// f95, kimochi, otomi, ryuu: all fields not modified by the user.
    #[default]
    Main,
    /// dlsite, vndb, egs, fanza, bangumi: only fill empty fields, add tags.
    Supplementary,
    /// sgdb: only logo, hero and (without a cover) cover.
    Artwork,
}

impl Role {
    /// The role of a site id; unknown ids count as primary source.
    pub fn of_site(site: &str) -> Role {
        match site {
            "dlsite" | "vndb" | "egs" | "fanza" | "bangumi" => Role::Supplementary,
            "sgdb" => Role::Artwork,
            _ => Role::Main,
        }
    }
}

/// Metadata of one game page. Image URLs are absolute but not yet checked against the
/// site's host list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrapedMeta {
    pub site: String,
    pub url: String,
    pub title: String,
    pub developer: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub engine: Option<String>,
    pub cover: Option<String>,
    pub screenshots: Vec<String>,
    pub released: Option<String>,
    /// Informational: `merge` derives the role itself from `site` (`Role::of_site`).
    pub role: Role,
    pub alt_titles: Vec<String>,
    pub publisher: Option<String>,
    /// 0-100.
    pub rating: Option<u8>,
    pub age_rating: Option<String>,
    /// Keys `rj`, `vndb`, `egs`, `fanza`, `bangumi`, `sgdb`.
    pub external_ids: std::collections::BTreeMap<String, String>,
    pub logo: Option<String>,
    pub hero: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrapeError {
    /// 403 or a verification page ("Just a moment...").
    Blocked,
    /// F95Zone: the user is no longer logged in in the F95 window.
    LoginRequired,
    NotFound,
    Network(String),
    /// The page did not have the expected layout.
    Layout(String),
    TooLarge,
    /// The library is in use on another PC: write nothing.
    ReadOnly,
    /// `game.json` or `_media` could not be read or written.
    Library(String),
    /// According to its title (and developer/version), the fetched page does not belong to the game.
    Mismatch,
}

impl std::fmt::Display for ScrapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            ScrapeError::Blocked => tr("scrape.blocked", &[]),
            ScrapeError::LoginRequired => tr("scrape.login_required", &[]),
            ScrapeError::NotFound => tr("scrape.not_found", &[]),
            ScrapeError::Network(e) => tr("scrape.network", &[("error", e)]),
            ScrapeError::Layout(w) => {
                let what = tr(&format!("scrape.field.{w}"), &[]);
                tr("scrape.layout", &[("what", &what)])
            }
            ScrapeError::TooLarge => tr("scrape.too_large", &[]),
            ScrapeError::ReadOnly => tr("scrape.read_only", &[]),
            ScrapeError::Library(e) => tr("scrape.library", &[("error", e)]),
            ScrapeError::Mismatch => tr("scrape.mismatch", &[]),
        };
        f.write_str(&s)
    }
}

impl std::error::Error for ScrapeError {}
