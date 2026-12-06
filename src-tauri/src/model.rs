use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Engine {
    RenPy,
    Unity,
    RpgMakerVxAce,
    RpgMakerMv,
    RpgMakerMz,
    Godot,
    Html,
    NwJs,
    WolfRpg,
    KiriKiri,
    TyranoScript,
    AliceSoft,
    /// Also an unknown (newer) value in `game.json` loads as `Unknown`.
    #[serde(other)]
    Unknown,
}

/// Result of parsing a folder or file name.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedName {
    pub title: String,
    pub version: Option<String>,
    pub label: Option<String>,
}

/// What the launcher must start for a game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "path", rename_all = "camelCase")]
pub enum LaunchTarget {
    Exe(std::path::PathBuf),
    Html(std::path::PathBuf),
}

/// Result of choosing a start exe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchPick {
    pub target: Option<LaunchTarget>,
    pub candidates: Vec<std::path::PathBuf>,
    pub confident: bool,
}

/// A game folder found in the library.
#[derive(Debug, Clone, PartialEq)]
pub struct GameRoot {
    pub path: std::path::PathBuf,
    pub engine: Engine,
    /// Name of the folder from which title/version are derived.
    pub name_source: String,
    /// Folder `name_source` comes from (highest ancestor under the library with exactly one root;
    /// otherwise the root itself).
    pub unit: std::path::PathBuf,
}

/// One version of a game in the library.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub id: i64,
    pub version: Option<String>,
    pub label: Option<String>,
    pub path: std::path::PathBuf,
    pub engine: Engine,
    pub target: Option<LaunchTarget>,
    pub candidates: Vec<std::path::PathBuf>,
    pub confident: bool,
    pub user_override: bool,
    pub added_at: i64,
    pub last_played: Option<i64>,
    pub playtime_secs: u64,
}

/// A game with all its versions (newest first).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSummary {
    pub id: i64,
    pub title: String,
    pub versions: Vec<VersionInfo>,
    pub default_version_id: i64,
    /// `true` if the default version is explicitly pinned (otherwise: newest).
    pub default_pinned: bool,
    pub last_played: Option<i64>,
    pub playtime_secs: u64,
    pub needs_attention: bool,
    /// The game files sit loose in the game folder (no version folder): see `organizer::repair`.
    pub loose_files: bool,
    /// Loose game files next to real version folders (soft: only clean up to `_attachments`).
    pub loose_beside_versions: bool,
    /// Absolute path of the cover in `common\<game>\_media\` (only if the file exists).
    pub cover: Option<String>,
    /// The game has an F95Zone link (see `SourceLink`).
    pub has_f95: bool,
    pub tags: Vec<String>,
    pub developer: Option<String>,
    pub alt_titles: Vec<String>,
    pub released: Option<String>,
    /// 0-100.
    pub rating: Option<u8>,
    /// Site ids of the linked sources.
    pub sources: Vec<String>,
    /// Absolute path of the logo (only if the file exists).
    pub logo: Option<String>,
    /// Absolute path of the hero image (only if the file exists).
    pub hero: Option<String>,
    /// Update label of the main source (see `updates::status`).
    pub update: Option<crate::updates::status::UpdateInfo>,
}

/// How thorough `rescan_with` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    /// Skips game roots with an unchanged fingerprint.
    Quick,
    /// Rescans every game root.
    Full,
}

/// Outcome of a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub added: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub rescanned: usize,
}
