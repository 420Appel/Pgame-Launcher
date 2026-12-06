use crate::fsops::write_atomic;
use crate::i18n::tr;
use crate::manifest::{
    self, GameManifest, MANIFEST_FILE, MANIFEST_SCHEMA, ManifestVersion, PriorIndex, PriorVersion,
    RECENT_SESSIONS_MAX, launch_from_manifest, launch_to_manifest, new_game_id, read_manifest,
};
use crate::model::{
    Engine, GameSummary, LaunchPick, LaunchTarget, ScanMode, ScanReport, VersionInfo,
};
use crate::naming::{compare_versions, parse_name, title_key};
use crate::scan::{
    WalkResult, detect_engine, find_game_roots_detailed, is_helper_exe, pick_launch_target,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, Serializer};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub enum LibError {
    NotFound(PathBuf),
    ReadOnly,
    Io(std::io::Error),
    Db(rusqlite::Error),
    /// Only for internal logging: a `game.json` could not be read or written.
    Manifest(PathBuf, String),
}

impl fmt::Display for LibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LibError::NotFound(p) => write!(
                f,
                "{}",
                tr("lib.not_found", &[("path", &p.display().to_string())])
            ),
            LibError::ReadOnly => write!(f, "{}", tr("lib.read_only", &[])),
            LibError::Io(e) => write!(f, "{}", tr("lib.file_error", &[("error", &e.to_string())])),
            LibError::Db(e) => write!(f, "{}", tr("lib.db_error", &[("error", &e.to_string())])),
            LibError::Manifest(p, e) => write!(f, "game.json {}: {e}", p.display()),
        }
    }
}

impl std::error::Error for LibError {}

impl Serialize for LibError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl From<std::io::Error> for LibError {
    fn from(e: std::io::Error) -> Self {
        LibError::Io(e)
    }
}

impl From<rusqlite::Error> for LibError {
    fn from(e: rusqlite::Error) -> Self {
        LibError::Db(e)
    }
}

type LibResult<T> = std::result::Result<T, LibError>;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS games(
    id INTEGER PRIMARY KEY,
    title_key TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    last_played INTEGER
);
CREATE TABLE IF NOT EXISTS versions(
    id INTEGER PRIMARY KEY,
    game_id INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    path TEXT NOT NULL UNIQUE,
    version TEXT,
    label TEXT,
    engine TEXT NOT NULL,
    target_json TEXT,
    candidates_json TEXT NOT NULL,
    confident INTEGER NOT NULL,
    user_override INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    added_at INTEGER NOT NULL
);";

const VERSION_COLS: &str = "id, version, label, path, engine, target_json, candidates_json, \
                            confident, user_override, added_at, last_played, playtime_secs";

/// Layout of the library folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Phase 1: game folders anywhere under the root.
    Legacy,
    /// Phase 2: `common\<game>\<version>` with `game.json` per game.
    Organized,
}

pub struct Library {
    root: PathBuf,
    conn: Connection,
    /// `PRAGMA user_version` at open (read-only opens without migrating).
    schema_version: i64,
    read_only: bool,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `"{mtime_secs}:{entry count}"` of the game root.
fn fingerprint(path: &Path) -> String {
    let mtime = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let count = fs::read_dir(path).map_or(0, |rd| rd.count());
    format!("{mtime}:{count}")
}

fn conv_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
}

fn to_json<T: Serialize>(v: &T) -> LibResult<String> {
    serde_json::to_string(v).map_err(|e| LibError::Db(conv_err(e)))
}

fn engine_str(e: Engine) -> String {
    serde_json::to_value(e)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn row_to_version(r: &rusqlite::Row) -> rusqlite::Result<VersionInfo> {
    let engine: String = r.get(4)?;
    let target: Option<String> = r.get(5)?;
    let candidates: String = r.get(6)?;
    Ok(VersionInfo {
        id: r.get(0)?,
        version: r.get(1)?,
        label: r.get(2)?,
        path: PathBuf::from(r.get::<_, String>(3)?),
        engine: serde_json::from_value(serde_json::Value::String(engine)).map_err(conv_err)?,
        target: target
            .map(|t| serde_json::from_str(&t))
            .transpose()
            .map_err(conv_err)?,
        candidates: serde_json::from_str(&candidates).map_err(conv_err)?,
        confident: r.get(7)?,
        user_override: r.get(8)?,
        added_at: r.get(9)?,
        last_played: r.get(10)?,
        playtime_secs: r.get::<_, i64>(11)?.max(0) as u64,
    })
}

/// Identity of a game in the organized layout: the game folder (not the title).
fn dir_key(folder: &str) -> String {
    format!("\u{1}dir:{}", folder.to_lowercase())
}

/// Id of the game with this title key; creates the game if it is still missing.
fn game_id_for(tx: &rusqlite::Transaction, key: &str, title: &str) -> LibResult<i64> {
    tx.execute(
        "INSERT INTO games(title_key, title) VALUES(?1, ?2) ON CONFLICT(title_key) DO UPDATE SET title = excluded.title",
        params![key, title],
    )?;
    Ok(
        tx.query_row("SELECT id FROM games WHERE title_key = ?1", [key], |r| {
            r.get(0)
        })?,
    )
}

/// Newest version first; `None` is oldest; equal -> newest `added_at` first.
fn newest_first(a: &VersionInfo, b: &VersionInfo) -> Ordering {
    newest_cmp(
        (a.version.as_deref(), a.added_at),
        (b.version.as_deref(), b.added_at),
    )
}

fn newest_cmp(a: (Option<&str>, i64), b: (Option<&str>, i64)) -> Ordering {
    let ord = match (a.0, b.0) {
        (Some(x), Some(y)) => compare_versions(y, x),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    ord.then(b.1.cmp(&a.1))
}

/// Newest version folder of a manifest (same order as `newest_first`: version, then `added_at`).
pub fn newest_folder(m: &GameManifest) -> Option<&ManifestVersion> {
    m.versions.iter().min_by(|a, b| {
        newest_cmp(
            (a.version.as_deref(), a.added_at),
            (b.version.as_deref(), b.added_at),
        )
    })
}

/// A known version in (or equal to) an unreadable folder stays in the index.
fn keep_under_unreadable(path: impl AsRef<Path>, unreadable: &[PathBuf]) -> bool {
    let path = path.as_ref();
    unreadable.iter().any(|u| path.starts_with(u))
}

/// Runs pending schema migrations via `PRAGMA user_version`.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v < 1 {
        conn.execute_batch(
            "BEGIN; ALTER TABLE versions ADD COLUMN last_played INTEGER; \
             PRAGMA user_version = 1; COMMIT;",
        )?;
    }
    if v < 2 {
        conn.execute_batch(
            "BEGIN; ALTER TABLE games ADD COLUMN folder TEXT; \
             ALTER TABLE games ADD COLUMN default_folder TEXT; \
             ALTER TABLE games ADD COLUMN manifest_error INTEGER NOT NULL DEFAULT 0; \
             ALTER TABLE versions ADD COLUMN folder TEXT; \
             PRAGMA user_version = 2; COMMIT;",
        )?;
    }
    if v < 3 {
        conn.execute_batch(
            "BEGIN; ALTER TABLE games ADD COLUMN playtime_secs INTEGER NOT NULL DEFAULT 0; \
             ALTER TABLE versions ADD COLUMN playtime_secs INTEGER NOT NULL DEFAULT 0; \
             PRAGMA user_version = 3; COMMIT;",
        )?;
    }
    if v < 4 {
        // File name of the cover in `_media\` (cache of game.json `media.cover`).
        conn.execute_batch(
            "BEGIN; ALTER TABLE games ADD COLUMN cover TEXT; \
             PRAGMA user_version = 4; COMMIT;",
        )?;
    }
    if v < 5 {
        // Does the manifest have an F95Zone link? (cache of game.json `sources`)
        conn.execute_batch(
            "BEGIN; ALTER TABLE games ADD COLUMN has_f95 INTEGER NOT NULL DEFAULT 0;              PRAGMA user_version = 5; COMMIT;",
        )?;
    }
    if v < 6 {
        // Cache of the display and search fields from `game.json` (see `MetaCache`).
        conn.execute_batch(
            "BEGIN; ALTER TABLE games ADD COLUMN meta_json TEXT; \
             PRAGMA user_version = 6; COMMIT;",
        )?;
    }
    Ok(())
}

/// Removes versions that were not seen anymore (except under unreadable folders) and empty games.
fn prune<'a>(
    tx: &rusqlite::Transaction,
    known: impl Iterator<Item = &'a String>,
    seen: &HashSet<String>,
    unreadable: &[PathBuf],
    keep_games: &HashSet<i64>,
    report: &mut ScanReport,
) -> LibResult<()> {
    for path in known.filter(|p| !seen.contains(*p)) {
        if keep_under_unreadable(path, unreadable) {
            report.unchanged += 1;
            continue;
        }
        tx.execute("DELETE FROM versions WHERE path = ?1", [path])?;
        report.removed += 1;
    }
    // Games without versions disappear, except a loose game folder that still has to be repaired.
    let mut st =
        tx.prepare("SELECT id FROM games WHERE id NOT IN (SELECT DISTINCT game_id FROM versions)")?;
    let orphans: Vec<i64> = st
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(st);
    for id in orphans.into_iter().filter(|id| !keep_games.contains(id)) {
        tx.execute("DELETE FROM games WHERE id = ?1", [id])?;
    }
    Ok(())
}

fn target_path(t: &LaunchTarget) -> &Path {
    match t {
        LaunchTarget::Exe(p) | LaunchTarget::Html(p) => p,
    }
}

/// Sum of file sizes, recursive; symlinks are not followed.
fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter_map(|e| {
            let m = fs::symlink_metadata(e.path()).ok()?;
            if m.is_dir() {
                Some(dir_size(&e.path()))
            } else if m.is_file() {
                Some(m.len())
            } else {
                None
            }
        })
        .sum()
}

fn skipped_version_dir(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with('.') || n == "_attachments" || n == "_bijlagen" || n == "_media"
}

/// Subfolders of `dir` (sorted) whose name passes the filter.
fn sub_dirs(dir: &Path, keep: impl Fn(&str) -> bool) -> std::io::Result<Vec<(String, PathBuf)>> {
    let mut v: Vec<(String, PathBuf)> = fs::read_dir(dir)?
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(n, _)| keep(n))
        .collect();
    v.sort();
    Ok(v)
}

fn has_non_helper_exe(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.ends_with(".exe") && e.path().is_file() && !is_helper_exe(&n)
        })
    })
}

/// Game root within a version folder: the folder itself or the first nested root found. `None` if
/// the folder (or a part of it) could not be read: then the index is left alone.
pub fn version_root(f: &Path) -> Option<PathBuf> {
    fs::read_dir(f).ok()?;
    if detect_engine(f) != Engine::Unknown || has_non_helper_exe(f) {
        return Some(f.to_path_buf());
    }
    let walked = find_game_roots_detailed(f).ok()?;
    match walked.roots.into_iter().next() {
        Some(g) => Some(g.path),
        None if !walked.unreadable.is_empty() => None,
        None => Some(f.to_path_buf()),
    }
}

fn new_manifest(title: &str) -> GameManifest {
    GameManifest {
        schema: MANIFEST_SCHEMA,
        id: new_game_id(),
        title: title.to_string(),
        versions: Vec::new(),
        default_version: None,
        save_dir_override: None,
        sources: Vec::new(),
        tags: Vec::new(),
        description: None,
        developer: None,
        last_played: None,
        playtime_secs: 0,
        added_at: now(),
        recent_sessions: Vec::new(),
        user_edited: Vec::new(),
        media: None,
        meta_status: None,
        latest_version: None,
        play_with: None,
        hints: None,
        alt_titles: Vec::new(),
        publisher: None,
        released: None,
        rating: None,
        age_rating: None,
        external_ids: Default::default(),
        field_sources: Default::default(),
        tag_sources: Default::default(),
        extra: Default::default(),
    }
}

/// Changes `game.json` if the content changes. Missing, broken or not writable is an
/// `Err(Manifest)`: the DB change stays and the next scan writes it back.
fn edit_manifest(game_dir: &Path, f: impl FnOnce(&mut GameManifest)) -> LibResult<()> {
    edit_manifest_with(game_dir, f)
}

/// Like `edit_manifest`, but returns the outcome of the closure. Only writes on a change.
pub(crate) fn edit_manifest_with<T>(
    game_dir: &Path,
    f: impl FnOnce(&mut GameManifest) -> T,
) -> LibResult<T> {
    let err = |e: String| LibError::Manifest(game_dir.to_path_buf(), e);
    let orig = read_manifest(game_dir)
        .map_err(|e| err(e.to_string()))?
        .ok_or_else(|| err(tr("lib.manifest_missing", &[])))?;
    let mut m = orig.clone();
    let out = f(&mut m);
    if m != orig {
        write_atomic(&game_dir.join(MANIFEST_FILE), &manifest::to_json(&m))
            .map_err(|e| err(e.to_string()))?;
    }
    Ok(out)
}

/// A name without a path: `_media\` files from the manifest must never escape that folder.
pub fn plain_media_name(n: &str) -> bool {
    if n.is_empty()
        || n == "."
        || n == ".."
        || n.ends_with(['.', ' '])
        || n.contains(['/', '\\', ':'])
        || n.chars().any(char::is_control)
    {
        return false;
    }
    // Reserved device names (with any extension).
    let stem = n
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let numbered = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.ends_with(|c: char| ('1'..='9').contains(&c));
    !(matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered)
}

/// Does the manifest have an F95Zone link?
fn has_f95_link(m: &GameManifest) -> bool {
    m.sources.iter().any(|s| s.site == "f95")
}

/// What the list, search and cards need from `game.json`, as JSON in the index.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetaCache {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    developer: Option<String>,
    #[serde(default)]
    alt_titles: Vec<String>,
    #[serde(default)]
    released: Option<String>,
    #[serde(default)]
    rating: Option<u8>,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    logo: Option<String>,
    #[serde(default)]
    hero: Option<String>,
    #[serde(default)]
    update: Option<crate::updates::status::UpdateInfo>,
    /// The game folder has loose game files (see `organizer::repair`).
    #[serde(default)]
    loose_files: bool,
    /// Loose game files next to real version folders (soft notice, cleaning up possible).
    #[serde(default)]
    loose_beside: bool,
}

fn meta_cache_json(m: &GameManifest, loose: (bool, bool)) -> String {
    let media = m.media.as_ref();
    let plain = |n: Option<&String>| n.filter(|n| plain_media_name(n)).cloned();
    let c = MetaCache {
        tags: m.tags.clone(),
        developer: m.developer.clone(),
        alt_titles: m.alt_titles.clone(),
        released: m.released.clone(),
        rating: m.rating,
        sources: m.sources.iter().map(|s| s.site.clone()).collect(),
        logo: plain(media.and_then(|x| x.logo.as_ref())),
        hero: plain(media.and_then(|x| x.hero.as_ref())),
        update: crate::updates::status::update_status(m),
        loose_files: loose.0,
        loose_beside: loose.1,
    };
    serde_json::to_string(&c).unwrap_or_default()
}

/// File name of the cover from the manifest (only a plain file name).
fn cover_name(m: &GameManifest) -> Option<String> {
    m.media
        .as_ref()
        .and_then(|md| md.cover.clone())
        .filter(|n| plain_media_name(n))
}

/// Is there an update label for this game? See `updates::status::update_status`.
pub fn update_available(m: &GameManifest) -> bool {
    crate::updates::status::update_status(m).is_some()
}

/// Where a version is located (organized layout only).
#[derive(Debug, Clone, PartialEq)]
pub struct GameLocation {
    pub game_id: i64,
    /// `<lib>\common\<folder>`
    pub game_dir: PathBuf,
    pub game_folder: String,
    pub version_folder: String,
    /// Game root within the version folder (= `VersionInfo.path`).
    pub version_root: PathBuf,
    pub title: String,
    pub engine: Engine,
    pub target: Option<LaunchTarget>,
}

/// A play session to be closed.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCommit {
    pub session_id: String,
    pub game_folder: String,
    pub version_folder: String,
    pub started_at: i64,
    pub secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    Applied,
    AlreadyApplied,
    /// The version folder is no longer in `game.json`: only the game total was added up.
    VersionGone,
}

fn invalid(msg: &str) -> LibError {
    LibError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))
}

/// A game folder name from a session file: exactly one normal path segment.
fn plain_folder_name(n: &str) -> bool {
    !n.is_empty()
        && n != "."
        && n != ".."
        && !n.contains(['\\', '/', ':', '\0'])
        && n.trim_end_matches([' ', '.']) == n
}

struct Existing {
    fingerprint: String,
    user_override: bool,
    target_json: Option<String>,
    candidates_json: String,
    confident: bool,
    last_played: Option<i64>,
}

impl Library {
    pub fn layout(&self) -> Layout {
        if self.root.join("common").is_dir() {
            Layout::Organized
        } else {
            Layout::Legacy
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `(game folder, version folder name)` of a version; only in the organized layout.
    fn locate(&self, version_id: i64) -> LibResult<Option<(PathBuf, String)>> {
        if self.layout() != Layout::Organized {
            return Ok(None);
        }
        let (g, v): (Option<String>, Option<String>) = self.conn.query_row(
            "SELECT g.folder, v.folder FROM versions v JOIN games g ON g.id = v.game_id \
             WHERE v.id = ?1",
            [version_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(g.zip(v).map(|(g, v)| (self.root.join("common").join(g), v)))
    }

    pub fn locate_version(&self, version_id: i64) -> LibResult<Option<GameLocation>> {
        if self.layout() != Layout::Organized {
            return Ok(None);
        }
        let row: Option<(i64, Option<String>, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT g.id, g.folder, g.title, v.folder FROM versions v \
                 JOIN games g ON g.id = v.game_id WHERE v.id = ?1",
                [version_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((game_id, Some(game_folder), title, Some(version_folder))) = row else {
            return Ok(None);
        };
        let v = self.version(version_id)?;
        Ok(Some(GameLocation {
            game_id,
            game_dir: self.root.join("common").join(&game_folder),
            game_folder,
            version_folder,
            version_root: v.path,
            title,
            engine: v.engine,
            target: v.target,
        }))
    }

    pub fn game_dir(&self, game_id: i64) -> LibResult<Option<PathBuf>> {
        if self.layout() != Layout::Organized {
            return Ok(None);
        }
        let folder: Option<Option<String>> = self
            .conn
            .query_row("SELECT folder FROM games WHERE id = ?1", [game_id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(folder.flatten().map(|f| self.root.join("common").join(f)))
    }

    pub fn version_id_by_folder(
        &self,
        game_folder: &str,
        version_folder: &str,
    ) -> LibResult<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT v.id FROM versions v JOIN games g ON g.id = v.game_id \
                 WHERE g.folder = ?1 COLLATE NOCASE AND v.folder = ?2 COLLATE NOCASE",
                params![game_folder, version_folder],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Brings the cover cache in the index in line with `game.json` of `game_dir` (after applying
    /// metadata). Unknown game or unreadable manifest: do nothing.
    pub fn sync_cover(&self, game_dir: &Path) -> LibResult<()> {
        let Some(name) = game_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
        else {
            return Ok(());
        };
        let Ok(Some(m)) = read_manifest(game_dir) else {
            return Ok(());
        };
        self.conn.execute(
            "UPDATE games SET cover = ?1, has_f95 = ?2, meta_json = ?3, title = ?5 \
             WHERE folder = ?4 COLLATE NOCASE",
            params![
                cover_name(&m),
                has_f95_link(&m),
                meta_cache_json(&m, crate::organizer::repair::loose_state(game_dir)),
                name,
                m.title.trim()
            ],
        )?;
        Ok(())
    }

    /// All games with their game folder (`common\<folder>`), for the rename proposal.
    pub fn game_folders(&self) -> LibResult<Vec<(i64, String)>> {
        let mut st = self
            .conn
            .prepare("SELECT id, folder FROM games WHERE folder IS NOT NULL ORDER BY id")?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Follows a renamed game folder in the index, so game and version ids (and everything attached
    /// to them: queue, download hint, selection) stay the same: `(old, new)` per folder. Only if
    /// the row of `old` exists and that of `new` does not yet; otherwise the next scan does the
    /// work (then with a new id). Only changes the index, not the disk.
    pub fn apply_folder_renames(&mut self, pairs: &[(String, String)]) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let common = self.root.join("common");
        let tx = self.conn.transaction()?;
        for (old, new) in pairs {
            let exists = |key: &str| -> rusqlite::Result<Option<i64>> {
                tx.query_row("SELECT id FROM games WHERE title_key = ?1", [key], |r| {
                    r.get(0)
                })
                .optional()
            };
            let Some(id) = exists(&dir_key(old))? else {
                continue;
            };
            if exists(&dir_key(new))?.is_some() {
                continue;
            }
            tx.execute(
                "UPDATE games SET title_key = ?1, folder = ?2 WHERE id = ?3",
                params![dir_key(new), new, id],
            )?;
            let old_prefix = format!("{}\\", common.join(old).display());
            let new_prefix = format!("{}\\", common.join(new).display());
            tx.execute(
                "UPDATE versions SET path = ?1 || substr(path, ?2) \
                 WHERE game_id = ?3 AND substr(path, 1, ?4) = ?5 COLLATE NOCASE",
                params![
                    new_prefix,
                    old_prefix.chars().count() as i64 + 1,
                    id,
                    old_prefix.chars().count() as i64,
                    old_prefix
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn game_id_by_folder(&self, game_folder: &str) -> LibResult<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM games WHERE folder = ?1 COLLATE NOCASE",
                [game_folder],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Reads `game.json` of a game; `None` in Legacy, or if the file is missing. A broken file is
    /// `Err(Manifest)`.
    pub fn manifest_of(&self, game_id: i64) -> LibResult<Option<GameManifest>> {
        let Some(dir) = self.game_dir(game_id)? else {
            return Ok(None);
        };
        read_manifest(&dir).map_err(|e| LibError::Manifest(dir, e.to_string()))
    }

    /// Adds `secs` to game and version, `lastPlayed = max(lastPlayed, started_at)`, and remembers
    /// the session id (idempotent). The DB cache follows `game.json` afterwards. Broken or missing
    /// manifest: `Err(Manifest)` and nothing written.
    pub fn commit_session(&mut self, c: &SessionCommit) -> LibResult<CommitOutcome> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        if self.layout() != Layout::Organized {
            return Err(LibError::Manifest(
                self.root.clone(),
                tr("lib.not_organized", &[]),
            ));
        }
        if !plain_folder_name(&c.game_folder) {
            return Err(invalid(&tr("lib.invalid_session_folder", &[])));
        }
        let gdir = self.root.join("common").join(&c.game_folder);
        let (outcome, game_secs, version_state, game_played) = edit_manifest_with(&gdir, |m| {
            if m.recent_sessions.contains(&c.session_id) {
                let v = m
                    .versions
                    .iter()
                    .find(|e| e.folder.eq_ignore_ascii_case(&c.version_folder));
                let v = v.map(|e| (e.playtime_secs, e.last_played));
                return (
                    CommitOutcome::AlreadyApplied,
                    m.playtime_secs,
                    v,
                    m.last_played,
                );
            }
            m.playtime_secs = m.playtime_secs.saturating_add(c.secs);
            m.last_played = m.last_played.max(Some(c.started_at));
            m.recent_sessions.push(c.session_id.clone());
            let excess = m.recent_sessions.len().saturating_sub(RECENT_SESSIONS_MAX);
            m.recent_sessions.drain(..excess);
            match m
                .versions
                .iter_mut()
                .find(|e| e.folder.eq_ignore_ascii_case(&c.version_folder))
            {
                Some(e) => {
                    e.playtime_secs = e.playtime_secs.saturating_add(c.secs);
                    e.last_played = e.last_played.max(Some(c.started_at));
                    let v = Some((e.playtime_secs, e.last_played));
                    (CommitOutcome::Applied, m.playtime_secs, v, m.last_played)
                }
                None => (
                    CommitOutcome::VersionGone,
                    m.playtime_secs,
                    None,
                    m.last_played,
                ),
            }
        })?;
        // DB cache equal to game.json.
        // game.json is already durable: a DB error is not an error, the next scan restores the
        // cache.
        let cache = self
            .conn
            .execute(
                "UPDATE games SET playtime_secs = ?1, last_played = ?2 \
                 WHERE folder = ?3 COLLATE NOCASE",
                params![game_secs as i64, game_played, c.game_folder],
            )
            .and_then(|_| match version_state {
                Some((secs, played)) => self.conn.execute(
                    "UPDATE versions SET playtime_secs = ?1, last_played = ?2 \
                     WHERE folder = ?3 COLLATE NOCASE AND game_id IN \
                     (SELECT id FROM games WHERE folder = ?4 COLLATE NOCASE)",
                    params![secs as i64, played, c.version_folder, c.game_folder],
                ),
                None => Ok(0),
            });
        if let Err(e) = cache {
            eprintln!("DB-cache na sessie-commit niet bijgewerkt: {e}");
        }
        Ok(outcome)
    }

    pub fn save_override(&self, game_id: i64) -> LibResult<Option<String>> {
        Ok(self
            .manifest_of(game_id)?
            .and_then(|m| m.save_dir_override)
            .map(|p| p.to_string_lossy().into_owned()))
    }

    /// Default launch mode from `game.json` (MTool, Japanese locale or nothing).
    pub fn play_with(&self, game_id: i64) -> LibResult<Option<crate::manifest::PlayWith>> {
        Ok(self.manifest_of(game_id)?.and_then(|m| m.play_with))
    }

    /// Sets the default launch mode: `"mtool"`, `"jpLocale"` or `None`/`"normal"` (clears the
    /// field).
    pub fn set_play_with(&mut self, game_id: i64, mode: Option<&str>) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let value = crate::manifest::PlayWith::parse(mode)
            .map_err(|()| invalid(&tr("lib.invalid_play_with", &[])))?;
        let dir = self
            .game_dir(game_id)?
            .ok_or_else(|| LibError::Manifest(self.root.clone(), tr("lib.no_game_json", &[])))?;
        edit_manifest_with(&dir, |m| m.play_with = value)
    }

    /// Remembers in `game.json` (`hints.<hint>Dismissed`) that the user dismissed a tip.
    pub fn dismiss_hint(&mut self, game_id: i64, hint: &str) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let kind = crate::manifest::HintKind::parse(hint)
            .ok_or_else(|| invalid(&tr("lib.invalid_hint", &[])))?;
        let dir = self
            .game_dir(game_id)?
            .ok_or_else(|| LibError::Manifest(self.root.clone(), tr("lib.no_game_json", &[])))?;
        edit_manifest_with(&dir, |m| {
            let h = m.hints.get_or_insert_with(Default::default);
            match kind {
                crate::manifest::HintKind::JpLocale => h.jp_locale_dismissed = true,
                crate::manifest::HintKind::Mtool => h.mtool_dismissed = true,
            }
        })
    }

    /// Sets (or clears with `None`) the manually chosen save folder in `game.json`.
    pub fn set_save_override(&mut self, game_id: i64, value: Option<String>) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let dir = self
            .game_dir(game_id)?
            .ok_or_else(|| LibError::Manifest(self.root.clone(), tr("lib.no_game_json", &[])))?;
        let value = value
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(v) = &value {
            let k = crate::saves::known::KnownDirs::under(&self.root);
            let bad = v.chars().count() > 1024
                || v.chars().any(char::is_control)
                || crate::saves::known::decode_dir(v, &self.root, &k).is_none();
            if bad {
                return Err(invalid(&tr("lib.invalid_save_folder", &[])));
            }
        }
        edit_manifest_with(&dir, |m| {
            m.save_dir_override = value.map(PathBuf::from);
        })
    }

    /// Only `game.json` title and `games.title`; trimmed, 1..=200 characters, no control
    /// characters.
    pub fn set_title(&mut self, game_id: i64, title: &str) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let title = title.trim();
        let n = title.chars().count();
        if n == 0
            || n > 200
            || title.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err(invalid(&tr("lib.invalid_title", &[])));
        }
        let dir = self
            .game_dir(game_id)?
            .ok_or_else(|| LibError::Manifest(self.root.clone(), tr("lib.no_game_json", &[])))?;
        edit_manifest_with(&dir, |m| {
            m.title = title.to_string();
            // A title typed by the user wins from now on over any source.
            if !m
                .user_edited
                .iter()
                .any(|f| f.eq_ignore_ascii_case("title"))
            {
                m.user_edited.push("title".into());
            }
            m.field_sources.remove("title");
            m.extra.remove(crate::scrape::merge::TITLE_BEFORE);
        })?;
        self.conn.execute(
            "UPDATE games SET title = ?1 WHERE id = ?2",
            params![title, game_id],
        )?;
        Ok(())
    }

    pub fn prior_index(&self) -> LibResult<PriorIndex> {
        let mut st = self.conn.prepare(
            "SELECT v.path, v.target_json, v.user_override, v.last_played, g.last_played, \
             v.added_at FROM versions v JOIN games g ON g.id = v.game_id",
        )?;
        let rows = st.query_map([], |r| {
            let target: Option<String> = r.get(1)?;
            let v_played: Option<i64> = r.get(3)?;
            let g_played: Option<i64> = r.get(4)?;
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                PriorVersion {
                    target: target
                        .map(|t| serde_json::from_str(&t))
                        .transpose()
                        .map_err(conv_err)?,
                    user_override: r.get(2)?,
                    last_played: v_played.or(g_played),
                    added_at: r.get(5)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_default_version(&mut self, game_id: i64, version_id: Option<i64>) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let folder: Option<String> = match version_id {
            Some(v) => Some(self.conn.query_row(
                "SELECT COALESCE(folder, path) FROM versions WHERE id = ?1 AND game_id = ?2",
                params![v, game_id],
                |r| r.get(0),
            )?),
            None => None,
        };
        let n = self.conn.execute(
            "UPDATE games SET default_folder = ?1 WHERE id = ?2",
            params![folder, game_id],
        )?;
        if n == 0 {
            return Err(LibError::Db(rusqlite::Error::QueryReturnedNoRows));
        }
        if self.layout() == Layout::Organized {
            let game_folder: Option<String> =
                self.conn
                    .query_row("SELECT folder FROM games WHERE id = ?1", [game_id], |r| {
                        r.get(0)
                    })?;
            if let Some(g) = game_folder {
                edit_manifest(&self.root.join("common").join(g), |m| {
                    m.default_version = folder;
                })?;
            }
        }
        Ok(())
    }

    pub fn open(root: &Path, host: &str) -> LibResult<Library> {
        if !root.is_dir() {
            return Err(LibError::NotFound(root.to_path_buf()));
        }
        // Checked before `.launcher` exists: only a completely empty folder is a new library.
        let was_empty = fs::read_dir(root)?.next().is_none();
        let dir = root.join(".launcher");
        fs::create_dir_all(&dir)?;
        let lock = dir.join("lock");
        let holder = fs::read_to_string(&lock).ok().map(|s| s.trim().to_string());
        let read_only = matches!(&holder, Some(h) if !h.is_empty() && h != host);
        if !read_only && holder.as_deref() != Some(host) {
            fs::write(&lock, host)?;
        }
        if was_empty && !read_only {
            for name in ["common", "inbox", "archive"] {
                fs::create_dir_all(root.join(name))?;
            }
        }
        let conn = Connection::open(dir.join("library.db"))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let version = |c: &Connection| -> i64 {
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap_or(0)
        };
        if read_only {
            // Another PC manages the index: never run schemas or migrations. Only a brand-new
            // (empty) file gets the schema, otherwise nothing can be read.
            let has_games: bool = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'games'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)
                .unwrap_or(true);
            if !has_games {
                let _ = conn.execute_batch(SCHEMA).and_then(|()| migrate(&conn));
            }
        } else {
            conn.execute_batch(SCHEMA).and_then(|()| migrate(&conn))?;
        }
        let schema_version = version(&conn);
        let mut lib = Library {
            root: root.to_path_buf(),
            conn,
            schema_version,
            read_only,
        };
        // Writing only: a read-only library does not touch the index and keeps the old (empty)
        // cache until the other PC updates the index.
        if !read_only {
            lib.backfill_meta_cache();
            // Rename runs whose index has not been updated yet (crash, resume, undo): before the
            // first scan, so game and version ids stay.
            for w in crate::organizer::rename::reconcile_runs(
                &mut lib,
                &crate::saves::changed::rename_proposals,
            ) {
                eprintln!("hernoemrun bijhouden: {w}");
            }
        }
        Ok(lib)
    }

    /// Fills `cover`, `has_f95` and `meta_json` once for games whose cache is still empty (existing
    /// library after a schema migration), from their `game.json`. A missing or broken manifest
    /// leaves the row alone; errors are not fatal.
    fn backfill_meta_cache(&self) {
        let rows: Vec<String> = self
            .conn
            .prepare("SELECT folder FROM games WHERE meta_json IS NULL AND folder IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_default();
        for f in rows {
            if plain_media_name(&f) {
                let _ = self.sync_cover(&self.root.join("common").join(&f));
            }
        }
    }

    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn rescan(&mut self) -> LibResult<ScanReport> {
        self.rescan_with(ScanMode::Quick)
    }

    pub fn rescan_with(&mut self, mode: ScanMode) -> LibResult<ScanReport> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        match self.layout() {
            Layout::Legacy => self.rescan_legacy(mode),
            Layout::Organized => self.rescan_organized(mode),
        }
    }

    fn rescan_legacy(&mut self, mode: ScanMode) -> LibResult<ScanReport> {
        let walked = find_game_roots_detailed(&self.root).map_err(|e| {
            if self.root.is_dir() {
                LibError::Io(e)
            } else {
                LibError::NotFound(self.root.clone())
            }
        })?;
        self.rescan_with_walk(mode, walked)
    }

    /// Processes a walk in the index; separate from `rescan_with` so tests can supply an artificial
    /// `WalkResult` (with unreadable folders).
    fn rescan_with_walk(&mut self, mode: ScanMode, walked: WalkResult) -> LibResult<ScanReport> {
        let roots = walked.roots;
        let unreadable = walked.unreadable;

        let tx = self.conn.transaction()?;
        let known: HashMap<String, (String, bool)> = {
            let mut st = tx.prepare("SELECT path, fingerprint, user_override FROM versions")?;
            st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut report = ScanReport {
            added: 0,
            removed: 0,
            unchanged: 0,
            rescanned: 0,
        };
        let mut seen = HashSet::new();
        for gr in &roots {
            let path_s = gr.path.to_string_lossy().into_owned();
            seen.insert(path_s.clone());
            let fp = fingerprint(&gr.path);
            let existing = known.get(&path_s);
            let mut renamed = false;
            if existing.is_some() {
                // The name source can shift without the root itself changing (batch folder).
                let parsed = parse_name(&gr.name_source);
                let key = title_key(&parsed.title);
                let (old_key, old_title, old_version, old_label): (
                    String,
                    String,
                    Option<String>,
                    Option<String>,
                ) = tx.query_row(
                    "SELECT g.title_key, g.title, v.version, v.label FROM versions v \
                     JOIN games g ON g.id = v.game_id WHERE v.path = ?1",
                    [&path_s],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?;
                if old_key != key || old_version != parsed.version || old_label != parsed.label {
                    let game_id = game_id_for(&tx, &key, &parsed.title)?;
                    tx.execute(
                        "UPDATE versions SET game_id=?1, version=?2, label=?3 WHERE path=?4",
                        params![game_id, parsed.version, parsed.label, path_s],
                    )?;
                    renamed = true;
                } else if old_title != parsed.title {
                    tx.execute(
                        "UPDATE games SET title=?1 WHERE title_key=?2",
                        params![parsed.title, key],
                    )?;
                }
            }
            if mode == ScanMode::Quick && matches!(existing, Some((old, _)) if *old == fp) {
                if renamed {
                    report.rescanned += 1;
                } else {
                    report.unchanged += 1;
                }
                continue;
            }
            let pick: LaunchPick = pick_launch_target(&gr.path, gr.engine);
            let engine = engine_str(detect_engine(&gr.path));
            let candidates = to_json(&pick.candidates)?;
            let target = pick.target.as_ref().map(to_json).transpose()?;
            if let Some((_, user_override)) = existing {
                if *user_override {
                    tx.execute(
                        "UPDATE versions SET engine=?1, candidates_json=?2, fingerprint=?3 \
                         WHERE path=?4",
                        params![engine, candidates, fp, path_s],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE versions SET engine=?1, target_json=?2, candidates_json=?3, \
                         confident=?4, fingerprint=?5 WHERE path=?6",
                        params![engine, target, candidates, pick.confident, fp, path_s],
                    )?;
                }
                report.rescanned += 1;
                continue;
            }
            let parsed = parse_name(&gr.name_source);
            let key = title_key(&parsed.title);
            let game_id = game_id_for(&tx, &key, &parsed.title)?;
            tx.execute(
                "INSERT INTO versions(game_id, path, version, label, engine, target_json, \
                 candidates_json, confident, user_override, fingerprint, added_at) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?10)",
                params![
                    game_id,
                    path_s,
                    parsed.version,
                    parsed.label,
                    engine,
                    target,
                    candidates,
                    pick.confident,
                    fp,
                    now()
                ],
            )?;
            report.added += 1;
        }
        prune(
            &tx,
            known.keys(),
            &seen,
            &unreadable,
            &HashSet::new(),
            &mut report,
        )?;
        tx.commit()?;
        Ok(report)
    }

    fn rescan_organized(&mut self, mode: ScanMode) -> LibResult<ScanReport> {
        let common = self.root.join("common");
        let game_dirs = sub_dirs(&common, |n| !n.starts_with('.')).map_err(|e| {
            if common.is_dir() {
                LibError::Io(e)
            } else {
                LibError::NotFound(self.root.clone())
            }
        })?;
        let tx = self.conn.transaction()?;
        let known: HashMap<String, Existing> = {
            let mut st = tx.prepare(
                "SELECT path, fingerprint, user_override, target_json, candidates_json, \
                 confident, last_played FROM versions",
            )?;
            st.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    Existing {
                        fingerprint: r.get(1)?,
                        user_override: r.get(2)?,
                        target_json: r.get(3)?,
                        candidates_json: r.get(4)?,
                        confident: r.get(5)?,
                        last_played: r.get(6)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut report = ScanReport {
            added: 0,
            removed: 0,
            unchanged: 0,
            rescanned: 0,
        };
        let mut seen = HashSet::new();
        let mut unreadable = Vec::new();
        // Loose game folders without versions: stay as a game (without a playable version).
        let mut keep_games: HashSet<i64> = HashSet::new();
        for (gname, gdir) in &game_dirs {
            let Ok(vdirs) = sub_dirs(gdir, |n| !skipped_version_dir(n)) else {
                unreadable.push(gdir.clone());
                continue;
            };
            let (mut m, corrupt, existed) = match read_manifest(gdir) {
                Ok(Some(m)) => (m, false, true),
                Ok(None) => (new_manifest(gname), false, false),
                Err(e) => {
                    eprintln!("{}", LibError::Manifest(gdir.clone(), e.to_string()));
                    (new_manifest(gname), true, false)
                }
            };
            let orig = m.clone();
            if m.title.trim().is_empty() {
                m.title = gname.clone();
            }
            // A title derived from the folder name (not edited, not from a source) that still
            // carries site tags or bracketed codes is derived again with the current naming rules.
            if !corrupt
                && !m.user_edited.iter().any(|f| f == "title")
                && !m.field_sources.contains_key("title")
                && m.title == crate::naming::parse_name_legacy(gname).title
            {
                let fresh = parse_name(gname).title;
                if !fresh.trim().is_empty() && fresh != m.title {
                    m.title = fresh;
                }
            }
            // Identity = game folder (not the title): two folders with the same title stay two
            // games.
            let key = dir_key(gname);
            let game_id = game_id_for(&tx, &key, &m.title)?;
            let db_game_played: Option<i64> = tx.query_row(
                "SELECT last_played FROM games WHERE id = ?1",
                [game_id],
                |r| r.get(0),
            )?;
            m.last_played = m.last_played.max(db_game_played);
            for (vname, f) in &vdirs {
                let idx = match m.versions.iter().position(|e| e.folder == *vname) {
                    Some(i) => i,
                    None => {
                        let p = parse_name(vname);
                        let version = p.version.or_else(|| {
                            vname
                                .starts_with(|c: char| c.is_ascii_digit())
                                .then(|| vname.clone())
                        });
                        m.versions.push(ManifestVersion {
                            folder: vname.clone(),
                            version,
                            label: p.label,
                            engine: Engine::Unknown,
                            launch: None,
                            user_override: false,
                            added_at: now(),
                            size_bytes: None,
                            last_played: None,
                            original_name: None,
                            source_archive: None,
                            file_count: None,
                            playtime_secs: 0,
                            extra: Default::default(),
                        });
                        m.versions.len() - 1
                    }
                };
                let Some(root) = version_root(f) else {
                    unreadable.push(f.clone());
                    continue;
                };
                let path_s = root.to_string_lossy().into_owned();
                seen.insert(path_s.clone());
                let fp = fingerprint(&root);
                let engine = detect_engine(&root);
                let existing = known.get(&path_s);
                let entry = &mut m.versions[idx];
                // DB state that the manifest lacks (failed write) is kept.
                if let Some(e) = existing {
                    entry.last_played = entry.last_played.max(e.last_played);
                    if e.user_override && !entry.user_override {
                        let kept: Option<LaunchTarget> = e
                            .target_json
                            .as_deref()
                            .and_then(|j| serde_json::from_str(j).ok());
                        if let Some(t) = kept.filter(|t| target_path(t).exists())
                            && let Some(l) = launch_to_manifest(f, &t)
                        {
                            entry.launch = Some(l);
                            entry.user_override = true;
                        }
                    }
                }
                let ov_target = entry
                    .user_override
                    .then_some(entry.launch.as_ref())
                    .flatten()
                    .map(|l| launch_from_manifest(f, l))
                    .filter(|t| target_path(t).exists());
                let user_override = ov_target.is_some();
                let reuse = existing
                    .filter(|e| mode == ScanMode::Quick && e.fingerprint == fp)
                    .filter(|e| e.user_override == user_override);
                let (target, candidates, confident) = match reuse {
                    Some(e) => (
                        ov_target.clone().or_else(|| {
                            e.target_json
                                .as_deref()
                                .and_then(|j| serde_json::from_str(j).ok())
                        }),
                        e.candidates_json.clone(),
                        e.confident,
                    ),
                    None => {
                        let pick: LaunchPick = pick_launch_target(&root, engine);
                        (
                            ov_target.clone().or(pick.target),
                            to_json(&pick.candidates)?,
                            user_override || pick.confident,
                        )
                    }
                };
                if existing.is_none() {
                    report.added += 1;
                } else if reuse.is_some() {
                    report.unchanged += 1;
                } else {
                    report.rescanned += 1;
                }
                if engine != Engine::Unknown {
                    entry.engine = engine;
                }
                if !entry.user_override
                    && let Some(l) = target.as_ref().and_then(|t| launch_to_manifest(f, t))
                {
                    entry.launch = Some(l);
                }
                if mode == ScanMode::Full {
                    entry.size_bytes = Some(dir_size(f));
                }
                tx.execute(
                    "INSERT INTO versions(game_id, path, version, label, engine, target_json, \
                     candidates_json, confident, user_override, fingerprint, added_at, \
                     last_played, folder, playtime_secs) \
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14) \
                     ON CONFLICT(path) DO UPDATE SET game_id=excluded.game_id, \
                     version=excluded.version, label=excluded.label, engine=excluded.engine, \
                     target_json=excluded.target_json, \
                     candidates_json=excluded.candidates_json, \
                     confident=excluded.confident, user_override=excluded.user_override, \
                     fingerprint=excluded.fingerprint, added_at=excluded.added_at, \
                     last_played=excluded.last_played, folder=excluded.folder, \
                     playtime_secs=excluded.playtime_secs",
                    params![
                        game_id,
                        path_s,
                        entry.version,
                        entry.label,
                        engine_str(engine),
                        target.as_ref().map(to_json).transpose()?,
                        candidates,
                        confident,
                        user_override,
                        fp,
                        entry.added_at,
                        entry.last_played,
                        vname,
                        entry.playtime_secs as i64
                    ],
                )?;
            }
            let names: HashSet<&String> = vdirs.iter().map(|(n, _)| n).collect();
            m.versions.retain(|e| names.contains(&e.folder));
            if m.default_version
                .as_ref()
                .is_some_and(|d| !names.contains(d))
            {
                m.default_version = None;
            }
            tx.execute(
                "UPDATE games SET folder=?1, default_folder=?2, last_played=?3, \
                 manifest_error=?4, playtime_secs=?5 WHERE id=?6",
                params![
                    gname,
                    m.default_version,
                    m.last_played,
                    corrupt,
                    m.playtime_secs as i64,
                    game_id
                ],
            )?;
            if !corrupt {
                let loose = crate::organizer::repair::loose_state(gdir);
                if loose.0 && vdirs.is_empty() {
                    keep_games.insert(game_id);
                }
                tx.execute(
                    "UPDATE games SET cover=?1, has_f95=?2, meta_json=?3 WHERE id=?4",
                    params![
                        cover_name(&m),
                        has_f95_link(&m),
                        meta_cache_json(&m, loose),
                        game_id
                    ],
                )?;
            }
            // A broken manifest is never overwritten; a new one only if there are versions.
            let wanted = m != orig || (!existed && !m.versions.is_empty());
            if !corrupt && wanted {
                let res = write_atomic(&gdir.join(MANIFEST_FILE), &manifest::to_json(&m));
                if let Err(e) = res {
                    eprintln!("{}", LibError::Manifest(gdir.clone(), e.to_string()));
                }
            }
        }
        prune(
            &tx,
            known.keys(),
            &seen,
            &unreadable,
            &keep_games,
            &mut report,
        )?;
        tx.commit()?;
        Ok(report)
    }

    pub fn games(&self) -> LibResult<Vec<GameSummary>> {
        // A read-only index from an older version does not have `has_f95` and `meta_json` (v5/v6)
        // yet and is not migrated: then the default values.
        let cache_cols = if self.schema_version >= 6 {
            "has_f95, meta_json"
        } else {
            "0 AS has_f95, NULL AS meta_json"
        };
        let mut st = self.conn.prepare(&format!(
            "SELECT id, title, last_played, default_folder, manifest_error, playtime_secs, \
                 folder, cover, {cache_cols} FROM games ORDER BY title COLLATE NOCASE"
        ))?;
        type GameRow = (
            i64,
            String,
            Option<i64>,
            Option<String>,
            bool,
            i64,
            Option<String>,
            Option<String>,
            bool,
            Option<String>,
        );
        let games: Vec<GameRow> = st
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut fst = self
            .conn
            .prepare("SELECT id, COALESCE(folder, path) FROM versions WHERE game_id = ?1")?;
        let mut vst = self.conn.prepare(&format!(
            "SELECT {VERSION_COLS} FROM versions WHERE game_id = ?1"
        ))?;
        let mut out = Vec::new();
        for (
            id,
            title,
            last_played,
            default_folder,
            manifest_error,
            playtime,
            folder,
            cover,
            has_f95,
            meta_json,
        ) in games
        {
            let mut versions: Vec<VersionInfo> = vst
                .query_map([id], row_to_version)?
                .collect::<rusqlite::Result<_>>()?;
            versions.sort_by(newest_first);
            let cache: MetaCache = meta_json
                .as_deref()
                .and_then(|j| serde_json::from_str(j).ok())
                .unwrap_or_default();
            // Without versions only show a loose game folder (to be able to repair).
            if versions.is_empty() && !cache.loose_files {
                continue;
            }
            let folders: HashMap<i64, String> = fst
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let pinned = default_folder.as_ref().and_then(|d| {
                versions
                    .iter()
                    .find(|v| folders.get(&v.id).is_some_and(|f| f == d))
            });
            let default_pinned = pinned.is_some();
            let first = pinned.or(versions.first());
            let last_played = versions
                .iter()
                .filter_map(|v| v.last_played)
                .chain(last_played)
                .max();
            let media_path = |name: Option<String>| {
                folder
                    .as_ref()
                    .zip(name)
                    .filter(|(f, c)| plain_media_name(f) && plain_media_name(c))
                    .map(|(f, c)| self.root.join("common").join(f).join("_media").join(c))
                    .filter(|p| {
                        // No reparse points (also not in `_media` itself), like `media_of`.
                        p.parent()
                            .and_then(|media| media.parent())
                            .is_some_and(crate::scrape::apply::media_dir_clean)
                            && std::fs::symlink_metadata(p).is_ok_and(|m| {
                                m.is_file()
                                    && !m.file_type().is_symlink()
                                    && !crate::attachments::is_reparse(&m)
                            })
                    })
                    .map(|p| p.to_string_lossy().into_owned())
            };
            let loose_files = cache.loose_files;
            let cover = media_path(cover);
            let logo = media_path(cache.logo);
            let hero = media_path(cache.hero);
            out.push(GameSummary {
                id,
                title,
                cover,
                has_f95,
                tags: cache.tags,
                developer: cache.developer,
                alt_titles: cache.alt_titles,
                released: cache.released,
                rating: cache.rating,
                sources: cache.sources,
                logo,
                hero,
                update: cache.update,
                default_version_id: first.map_or(0, |v| v.id),
                default_pinned,
                needs_attention: manifest_error
                    || first.is_none_or(|v| v.target.is_none())
                    || loose_files,
                loose_files,
                loose_beside_versions: cache.loose_beside,
                last_played,
                playtime_secs: playtime.max(0) as u64,
                versions,
            });
        }
        Ok(out)
    }

    pub fn version(&self, version_id: i64) -> LibResult<VersionInfo> {
        Ok(self.conn.query_row(
            &format!("SELECT {VERSION_COLS} FROM versions WHERE id = ?1"),
            [version_id],
            row_to_version,
        )?)
    }

    pub fn set_launch_override(&mut self, version_id: i64, target: LaunchTarget) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        let located = self.locate(version_id)?;
        let launch = match &located {
            Some((gdir, vname)) => Some(
                launch_to_manifest(&gdir.join(vname), &target).ok_or_else(|| {
                    LibError::Manifest(gdir.clone(), tr("lib.target_outside", &[]))
                })?,
            ),
            None => None,
        };
        let n = self.conn.execute(
            "UPDATE versions SET target_json=?1, confident=1, user_override=1 WHERE id=?2",
            params![to_json(&target)?, version_id],
        )?;
        if n == 0 {
            return Err(LibError::Db(rusqlite::Error::QueryReturnedNoRows));
        }
        if let (Some((gdir, vname)), Some(l)) = (located, launch) {
            edit_manifest(&gdir, |m| {
                if let Some(e) = m.versions.iter_mut().find(|e| e.folder == vname) {
                    e.launch = Some(l);
                    e.user_override = true;
                }
            })?;
        }
        Ok(())
    }

    pub fn mark_played(&mut self, version_id: i64, unix_ts: i64) -> LibResult<()> {
        if self.read_only {
            return Err(LibError::ReadOnly);
        }
        self.conn.execute(
            "UPDATE versions SET last_played=?1 WHERE id=?2",
            params![unix_ts, version_id],
        )?;
        self.conn.execute(
            "UPDATE games SET last_played=?1 \
             WHERE id=(SELECT game_id FROM versions WHERE id=?2)",
            params![unix_ts, version_id],
        )?;
        if let Some((gdir, vname)) = self.locate(version_id)? {
            edit_manifest(&gdir, |m| {
                m.last_played = Some(unix_ts);
                if let Some(e) = m.versions.iter_mut().find(|e| e.folder == vname) {
                    e.last_played = Some(unix_ts);
                }
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::make_tree;
    use tempfile::tempdir;

    fn open(root: &Path) -> Library {
        Library::open(root, "PC-A").unwrap()
    }

    fn ver<'a>(g: &'a GameSummary, v: &str) -> &'a VersionInfo {
        g.versions
            .iter()
            .find(|x| x.version.as_deref() == Some(v))
            .unwrap()
    }

    #[test]
    fn groups_versions_newest_first() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "Summertime V1/Summertime.exe",
                "Summertime V2/Summertime.exe",
            ],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Summertime");
        assert_eq!(games[0].versions.len(), 2);
        assert_eq!(games[0].default_version_id, ver(&games[0], "2").id);
        assert_eq!(games[0].versions[0].version.as_deref(), Some("2"));
    }

    #[test]
    fn second_rescan_is_unchanged() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe", "B_v1/B.exe"]);
        let mut lib = open(d.path());
        let first = lib.rescan().unwrap();
        assert_eq!(first.added, 2);
        let second = lib.rescan().unwrap();
        assert_eq!(
            second,
            ScanReport {
                added: 0,
                removed: 0,
                rescanned: 0,
                unchanged: 2
            }
        );
    }

    #[test]
    fn override_survives_removal_of_other_game() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe", "B_v1/B.exe", "B_v1/Other.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let b = lib
            .games()
            .unwrap()
            .into_iter()
            .find(|g| g.title == "B")
            .unwrap();
        let target = LaunchTarget::Exe(d.path().join("B_v1").join("B.exe"));
        lib.set_launch_override(b.default_version_id, target.clone())
            .unwrap();
        fs::remove_dir_all(d.path().join("A_v1")).unwrap();
        let r = lib.rescan().unwrap();
        assert_eq!(r.removed, 1);
        let v = lib.version(b.default_version_id).unwrap();
        assert!(v.user_override);
        assert_eq!(v.target, Some(target));
        make_tree(d.path(), &["C_v1/C.exe"]);
        assert_eq!(lib.rescan().unwrap().added, 1);
        assert_eq!(lib.games().unwrap().len(), 2);
    }

    #[test]
    fn override_kept_when_folder_changes() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["B_v1/B.exe", "B_v1/Other.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let id = lib.games().unwrap()[0].default_version_id;
        let target = LaunchTarget::Exe(d.path().join("B_v1").join("B.exe"));
        lib.set_launch_override(id, target.clone()).unwrap();
        make_tree(d.path(), &["B_v1/extra.txt"]);
        let r = lib.rescan().unwrap();
        assert_eq!(r.rescanned, 1);
        let v = lib.version(id).unwrap();
        assert!(v.user_override && v.confident);
        assert_eq!(v.target, Some(target));
    }

    #[test]
    fn stray_exe_next_to_real_versions_is_a_soft_note_not_attention() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/N/v0.5/N.exe",
                "common/N/v0.6/N.exe",
                "common/N/Setup.exe",
            ],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.versions.len(), 2);
        assert!(!g.loose_files && !g.needs_attention);
        assert!(g.loose_beside_versions);
    }

    #[test]
    fn loose_game_folder_without_versions_is_listed() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/Loose/Game.exe",
                "common/Loose/data.pak",
                "common/Normal/1.0/N.exe",
                "common/Empty/readme.txt",
            ],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        // Also stays after a second scan (prune did not delete it).
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        let titles: Vec<&str> = games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Loose", "Normal"]);
        let g = &games[0];
        assert!(g.versions.is_empty());
        assert!(g.loose_files && g.needs_attention);
        assert_eq!(g.default_version_id, 0);
        assert!(!games[1].loose_files);
        // After repairing (version folder created) it is a regular game.
        fs::create_dir_all(d.path().join("common/Loose/1.0")).unwrap();
        fs::rename(
            d.path().join("common/Loose/Game.exe"),
            d.path().join("common/Loose/1.0/Game.exe"),
        )
        .unwrap();
        fs::rename(
            d.path().join("common/Loose/data.pak"),
            d.path().join("common/Loose/1.0/data.pak"),
        )
        .unwrap();
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.versions.len(), 1);
        assert!(!g.loose_files);
    }

    #[test]
    fn doubtful_game_needs_attention_until_override() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["Zeta_v1/Alpha.exe", "Zeta_v1/Beta.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert!(g.needs_attention);
        let t = LaunchTarget::Exe(d.path().join("Zeta_v1").join("Alpha.exe"));
        lib.set_launch_override(g.default_version_id, t).unwrap();
        assert!(!lib.games().unwrap()[0].needs_attention);
    }

    #[test]
    fn open_missing_dir_is_not_found() {
        let d = tempdir().unwrap();
        assert!(matches!(
            Library::open(&d.path().join("nope"), "PC-A"),
            Err(LibError::NotFound(_))
        ));
    }

    #[test]
    fn renamed_library_is_not_found_and_keeps_old_list() {
        let d = tempdir().unwrap();
        let root = d.path().join("lib");
        make_tree(&root, &["A_v1/A.exe"]);
        let mut lib = open(&root);
        lib.rescan().unwrap();
        // On Windows the open index blocks a real rename; simulate the folder disappearing.
        lib.root = d.path().join("lib2");
        assert!(matches!(lib.rescan(), Err(LibError::NotFound(_))));
        assert_eq!(lib.games().unwrap().len(), 1);
    }

    #[test]
    fn empty_folder_is_set_up_as_organized() {
        let d = tempdir().unwrap();
        let lib = Library::open(d.path(), "PC-A").unwrap();
        for n in ["common", "inbox", "archive"] {
            assert!(d.path().join(n).is_dir(), "{n} missing");
        }
        assert_eq!(lib.layout(), Layout::Organized);
    }

    #[test]
    fn folder_with_content_stays_legacy() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["Loose_v1/Loose.exe"]);
        let lib = Library::open(d.path(), "PC-A").unwrap();
        assert_eq!(lib.layout(), Layout::Legacy);
        for n in ["common", "inbox", "archive"] {
            assert!(!d.path().join(n).exists(), "{n} must not be created");
        }
    }

    #[test]
    fn folder_with_only_launcher_dir_stays_legacy() {
        let d = tempdir().unwrap();
        fs::create_dir(d.path().join(".launcher")).unwrap();
        let lib = Library::open(d.path(), "PC-A").unwrap();
        assert_eq!(lib.layout(), Layout::Legacy);
        assert!(!d.path().join("common").exists());
    }

    #[test]
    fn second_open_changes_nothing() {
        let d = tempdir().unwrap();
        drop(Library::open(d.path(), "PC-A").unwrap());
        fs::remove_dir(d.path().join("inbox")).unwrap();
        let lib = Library::open(d.path(), "PC-A").unwrap();
        assert_eq!(lib.layout(), Layout::Organized);
        assert!(!d.path().join("inbox").exists());
    }

    #[test]
    fn read_only_library_is_not_set_up() {
        let d = tempdir().unwrap();
        fs::create_dir(d.path().join(".launcher")).unwrap();
        fs::write(d.path().join(".launcher").join("lock"), "PC-A").unwrap();
        let lib = Library::open(d.path(), "PC-B").unwrap();
        assert!(lib.read_only());
        for n in ["common", "inbox", "archive"] {
            assert!(!d.path().join(n).exists());
        }
    }

    #[test]
    fn lock_marks_second_host_read_only() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe"]);
        let a = Library::open(d.path(), "PC-A").unwrap();
        assert!(!a.read_only());
        let lock = d.path().join(".launcher").join("lock");
        assert_eq!(fs::read_to_string(&lock).unwrap().trim(), "PC-A");
        let mut b = Library::open(d.path(), "PC-B").unwrap();
        assert!(b.read_only());
        assert!(matches!(b.rescan(), Err(LibError::ReadOnly)));
        let again = Library::open(d.path(), "PC-A").unwrap();
        assert!(!again.read_only());
    }

    #[test]
    fn batch_folder_gaining_second_game_regroups() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["Batch/Alpha_v1/Alpha.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let titles = |l: &Library| -> Vec<String> {
            l.games().unwrap().into_iter().map(|g| g.title).collect()
        };
        assert_eq!(titles(&lib), vec!["Batch"]);
        make_tree(d.path(), &["Batch/Beta-0.2/Beta.exe"]);
        let r = lib.rescan().unwrap();
        assert_eq!((r.added, r.rescanned, r.removed), (1, 1, 0));
        assert_eq!(titles(&lib), vec!["Alpha", "Beta"]);
        let alpha = lib.games().unwrap().remove(0);
        assert_eq!(alpha.versions[0].version.as_deref(), Some("1"));
    }

    #[test]
    fn read_only_blocks_writes() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe"]);
        let mut a = Library::open(d.path(), "PC-A").unwrap();
        a.rescan().unwrap();
        let id = a.games().unwrap()[0].default_version_id;
        let mut b = Library::open(d.path(), "PC-B").unwrap();
        let t = LaunchTarget::Exe(d.path().join("A_v1").join("A.exe"));
        assert!(matches!(
            b.set_launch_override(id, t),
            Err(LibError::ReadOnly)
        ));
        assert!(matches!(b.mark_played(id, 1), Err(LibError::ReadOnly)));
    }

    #[test]
    fn mark_played_sets_last_played() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.last_played, None);
        lib.mark_played(g.default_version_id, 1234).unwrap();
        assert_eq!(lib.games().unwrap()[0].last_played, Some(1234));
    }

    #[test]
    fn lib_error_serializes_as_string() {
        let e = LibError::ReadOnly;
        assert_eq!(serde_json::to_string(&e).unwrap(), format!("\"{e}\""));
    }

    #[test]
    fn title_case_propagates() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["summertime V1/Summertime.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        assert_eq!(lib.games().unwrap()[0].title, "summertime");
        fs::rename(
            d.path().join("summertime V1"),
            d.path().join("Summertime V1"),
        )
        .unwrap();
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Summertime");
    }

    #[test]
    fn last_played_follows_version() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["B/Alpha_v1/Alpha.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.title, "B");
        lib.mark_played(g.default_version_id, 100).unwrap();
        make_tree(d.path(), &["B/Beta-0.2/Beta.exe"]);
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        let alpha = games.iter().find(|g| g.title == "Alpha").unwrap();
        assert_eq!(alpha.last_played, Some(100));
        assert_eq!(alpha.versions[0].last_played, Some(100));
        let beta = games.iter().find(|g| g.title == "Beta").unwrap();
        assert_eq!(beta.last_played, None);
    }

    #[test]
    fn full_rescan_sees_subfolder_change() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["G/G.exe", "G/sub/"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        make_tree(d.path(), &["G/sub/Other.exe"]);
        let r = lib.rescan().unwrap();
        assert_eq!(r.unchanged, 1);
        let id = lib.games().unwrap()[0].default_version_id;
        assert_eq!(lib.version(id).unwrap().candidates.len(), 1);
        let r = lib.rescan_with(ScanMode::Full).unwrap();
        assert_eq!(r.rescanned, 1);
        assert_eq!(lib.version(id).unwrap().candidates.len(), 2);
    }

    #[test]
    fn read_only_open_does_not_migrate_an_old_index() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe"]);
        let dir = d.path().join(".launcher");
        fs::create_dir_all(&dir).unwrap();
        // Index of an older version (user_version 4, without has_f95 and meta_json) and another PC
        // holding the lock.
        {
            let c = Connection::open(dir.join("library.db")).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(
                "ALTER TABLE versions ADD COLUMN last_played INTEGER; \
                 ALTER TABLE games ADD COLUMN folder TEXT; \
                 ALTER TABLE games ADD COLUMN default_folder TEXT; \
                 ALTER TABLE games ADD COLUMN manifest_error INTEGER NOT NULL DEFAULT 0; \
                 ALTER TABLE versions ADD COLUMN folder TEXT; \
                 ALTER TABLE games ADD COLUMN playtime_secs INTEGER NOT NULL DEFAULT 0; \
                 ALTER TABLE versions ADD COLUMN playtime_secs INTEGER NOT NULL DEFAULT 0; \
                 ALTER TABLE games ADD COLUMN cover TEXT; \
                 INSERT INTO games(id, title_key, title) VALUES(1,'a','A'); \
                 PRAGMA user_version = 4;",
            )
            .unwrap();
        }
        fs::write(dir.join("lock"), "PC-A").unwrap();
        let before = fs::read(dir.join("library.db")).unwrap();
        let ro = Library::open(d.path(), "PC-B").unwrap();
        assert!(ro.read_only());
        // Reading works without the new columns (no error).
        ro.games().unwrap();
        let uv: i64 = ro
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 4);
        drop(ro);
        assert_eq!(fs::read(dir.join("library.db")).unwrap(), before);
    }

    #[test]
    fn schema_upgrade_keeps_data() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe"]);
        let dir = d.path().join(".launcher");
        fs::create_dir_all(&dir).unwrap();
        {
            let c = Connection::open(dir.join("library.db")).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(
                "INSERT INTO games(id, title_key, title) VALUES(1,'a','A');
                 INSERT INTO versions(id, game_id, path, engine, candidates_json, confident,                  user_override, fingerprint, added_at) VALUES(1,1,'x','unknown','[]',1,1,'0:0',5);",
            )
            .unwrap();
        }
        let lib = open(d.path());
        let uv: i64 = lib
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 6);
        let v = lib.version(1).unwrap();
        assert!(v.user_override);
        assert_eq!(v.last_played, None);
    }

    #[test]
    fn unreadable_dir_keeps_index() {
        let un = vec![PathBuf::from("lib").join("Pack")];
        assert!(keep_under_unreadable("lib/Pack", &un));
        assert!(keep_under_unreadable("lib/Pack/G", &un));
        assert!(!keep_under_unreadable("lib/Packer/G", &un));
        assert!(!keep_under_unreadable("lib/Other", &un));
        assert!(!keep_under_unreadable("lib/Other", &[]));
    }

    #[test]
    fn rescan_keeps_known_version_under_unreadable_dir() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["Pack/G_v1/G.exe", "Other_v1/O.exe"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        assert_eq!(lib.games().unwrap().len(), 2);
        // Simulate a walk in which Pack was unreadable and so yielded no roots.
        let walked = find_game_roots_detailed(d.path()).unwrap();
        let roots = walked
            .roots
            .into_iter()
            .filter(|r| !r.path.starts_with(d.path().join("Pack")))
            .collect();
        let w = WalkResult {
            roots,
            unreadable: vec![d.path().join("Pack")],
        };
        let r = lib.rescan_with_walk(ScanMode::Quick, w).unwrap();
        assert_eq!((r.removed, r.unchanged), (0, 2));
        assert_eq!(lib.games().unwrap().len(), 2);
        // Without an unreadable notice it is deleted.
        let w = WalkResult {
            roots: find_game_roots_detailed(d.path())
                .unwrap()
                .roots
                .into_iter()
                .filter(|r| !r.path.starts_with(d.path().join("Pack")))
                .collect(),
            unreadable: vec![],
        };
        assert_eq!(lib.rescan_with_walk(ScanMode::Quick, w).unwrap().removed, 1);
    }
}

#[cfg(test)]
mod organized_tests {
    use super::*;
    use crate::manifest::{ManifestLaunch, PlayWith, to_json as manifest_json};
    use crate::test_support::make_tree;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn open(root: &Path) -> Library {
        Library::open(root, "PC-A").unwrap()
    }

    fn write_manifest(game_dir: &Path, title: &str, folders: &[&str]) {
        let mut m = new_manifest(title);
        for f in folders {
            m.versions.push(ManifestVersion {
                folder: (*f).into(),
                version: Some((*f).into()),
                label: None,
                engine: Engine::Unknown,
                launch: None,
                user_override: false,
                added_at: 1,
                size_bytes: None,
                last_played: None,
                original_name: None,
                source_archive: None,
                file_count: None,
                playtime_secs: 0,
                extra: Default::default(),
            });
        }
        fs::write(game_dir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
    }

    fn ver<'a>(g: &'a GameSummary, v: &str) -> &'a VersionInfo {
        g.versions
            .iter()
            .find(|x| x.version.as_deref() == Some(v))
            .unwrap()
    }

    #[test]
    fn organized_groups_versions() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/Summertime/1/Summertime.exe",
                "common/Summertime/2/Summertime.exe",
            ],
        );
        write_manifest(
            &d.path().join("common").join("Summertime"),
            "Summertime",
            &["1", "2"],
        );
        let mut lib = open(d.path());
        assert_eq!(lib.layout(), Layout::Organized);
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].versions.len(), 2);
        assert_eq!(games[0].default_version_id, ver(&games[0], "2").id);
        assert!(!games[0].default_pinned);
    }

    #[test]
    fn folder_derived_title_with_site_tags_is_cleaned_on_rescan() {
        let d = tempdir().unwrap();
        let folder = "[Kimochi] [RJ01353111] Mama Tomo";
        make_tree(d.path(), &[&format!("common/{folder}/1/G.exe")]);
        let gdir = d.path().join("common").join(folder);
        let legacy = crate::naming::parse_name_legacy(folder).title;
        assert_ne!(legacy, crate::naming::parse_name(folder).title);
        write_manifest(&gdir, &legacy, &["1"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        assert_eq!(read_manifest(&gdir).unwrap().unwrap().title, "Mama Tomo");
        assert_eq!(lib.games().unwrap()[0].title, "Mama Tomo");
        // An edited title, a title from a source or a different title stays.
        for case in 0..3 {
            let mut m = read_manifest(&gdir).unwrap().unwrap();
            m.title = legacy.clone();
            match case {
                0 => m.user_edited = vec!["title".into()],
                1 => {
                    m.user_edited.clear();
                    m.field_sources.insert("title".into(), "otomi".into());
                }
                _ => {
                    m.field_sources.clear();
                    m.title = "Mijn eigen titel".into();
                }
            }
            let kept = m.title.clone();
            fs::write(gdir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
            lib.rescan().unwrap();
            assert_eq!(
                read_manifest(&gdir).unwrap().unwrap().title,
                kept,
                "case {case}"
            );
        }
    }

    #[test]
    fn manifest_override_is_used() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/bin/G.exe", "common/G/1/Other.exe"]);
        let gdir = d.path().join("common").join("G");
        write_manifest(&gdir, "G", &["1"]);
        let mut m = read_manifest(&gdir).unwrap().unwrap();
        m.versions[0].launch = Some(ManifestLaunch::Exe(PathBuf::from("bin\\G.exe")));
        m.versions[0].user_override = true;
        fs::write(gdir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let v = lib.games().unwrap().remove(0).versions.remove(0);
        assert_eq!(v.target, Some(LaunchTarget::Exe(gdir.join("1/bin/G.exe"))));
        assert!(v.user_override);
    }

    #[test]
    fn new_version_folder_added_to_manifest() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/Summertime/1/Summertime.exe",
                "common/Summertime/2/Summertime.exe",
            ],
        );
        let gdir = d.path().join("common").join("Summertime");
        write_manifest(&gdir, "Summertime", &["1", "2"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        make_tree(d.path(), &["common/Summertime/3/Summertime.exe"]);
        lib.rescan().unwrap();
        assert_eq!(lib.games().unwrap()[0].versions.len(), 3);
        let m = read_manifest(&gdir).unwrap().unwrap();
        let e = m.versions.iter().find(|e| e.folder == "3").unwrap();
        assert_eq!(e.version.as_deref(), Some("3"));
    }

    #[test]
    fn missing_manifest_created() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/FarmDystopia/0.0.3/FarmDystopia.exe",
                "common/FarmDystopia/0.0.3/FarmDystopia.pck",
            ],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let gdir = d.path().join("common").join("FarmDystopia");
        let m = read_manifest(&gdir).unwrap().unwrap();
        assert_eq!(m.title, "FarmDystopia");
        assert_eq!(m.versions[0].engine, Engine::Godot);
        assert_eq!(lib.games().unwrap()[0].versions[0].engine, Engine::Godot);
        // Second scan writes nothing new.
        let before = fs::read_to_string(gdir.join(MANIFEST_FILE)).unwrap();
        lib.rescan().unwrap();
        assert_eq!(
            fs::read_to_string(gdir.join(MANIFEST_FILE)).unwrap(),
            before
        );
    }

    #[test]
    fn nested_root_in_version_folder() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/Satani/1.12/RJ01034061/佐谷/Game.exe",
                "common/Satani/1.12/RJ01034061/佐谷/www/js/rpg_core.js",
            ],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let v = lib.games().unwrap().remove(0).versions.remove(0);
        assert!(v.path.ends_with("佐谷"));
        assert!(matches!(v.target, Some(LaunchTarget::Exe(p)) if p.ends_with("Game.exe")));
    }

    #[test]
    fn bijlagen_media_are_not_versions() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/G/_attachments/a.pdf",
                "common/G/_media/c.jpg",
                "common/G/1/G.exe",
            ],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        assert_eq!(lib.games().unwrap()[0].versions.len(), 1);
    }

    #[test]
    fn rebuild_from_manifests() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &[
                "common/G/1/G.exe",
                "common/G/1/Other.exe",
                "common/G/2/G.exe",
            ],
        );
        let gdir = d.path().join("common").join("G");
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        let v1 = ver(&g, "1").id;
        let target = LaunchTarget::Exe(gdir.join("1").join("Other.exe"));
        lib.set_launch_override(v1, target.clone()).unwrap();
        lib.mark_played(v1, 777).unwrap();
        lib.set_default_version(g.id, Some(v1)).unwrap();
        drop(lib);
        fs::remove_file(d.path().join(".launcher").join("library.db")).unwrap();
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.title, "G");
        assert_eq!(g.versions.len(), 2);
        assert!(g.default_pinned);
        let v = ver(&g, "1");
        assert_eq!(g.default_version_id, v.id);
        assert_eq!(v.target, Some(target));
        assert!(v.user_override);
        assert_eq!(v.last_played, Some(777));
        assert_eq!(g.last_played, Some(777));
    }

    #[test]
    fn corrupt_manifest_not_overwritten() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let mf = d.path().join("common").join("G").join(MANIFEST_FILE);
        fs::write(&mf, "{kapot").unwrap();
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert!(g.needs_attention);
        let id = g.versions[0].id;
        // The DB change stays, but the error is reported.
        assert!(matches!(
            lib.mark_played(id, 5),
            Err(LibError::Manifest(..))
        ));
        assert!(matches!(
            lib.set_default_version(g.id, Some(id)),
            Err(LibError::Manifest(..))
        ));
        assert_eq!(lib.version(id).unwrap().last_played, Some(5));
        lib.rescan_with(ScanMode::Full).unwrap();
        assert_eq!(fs::read(&mf).unwrap(), b"{kapot");
    }

    #[test]
    fn manifest_write_failure_is_reported_and_db_state_survives_rescan() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe", "common/G/1/Other.exe"]);
        let gdir = d.path().join("common").join("G");
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let id = lib.games().unwrap()[0].versions[0].id;
        let target = LaunchTarget::Exe(gdir.join("1").join("Other.exe"));
        // Manifest disappears: writing fails, the DB keeps the choice.
        fs::remove_file(gdir.join(MANIFEST_FILE)).unwrap();
        assert!(matches!(
            lib.set_launch_override(id, target.clone()),
            Err(LibError::Manifest(..))
        ));
        assert!(matches!(
            lib.mark_played(id, 99),
            Err(LibError::Manifest(..))
        ));
        // Target outside the version folder: error, DB untouched.
        let outside = LaunchTarget::Exe(d.path().join("elders.exe"));
        assert!(matches!(
            lib.set_launch_override(id, outside),
            Err(LibError::Manifest(..))
        ));
        // The new manifest lacks the state, the scan writes it back.
        write_manifest(&gdir, "G", &["1"]);
        lib.rescan_with(ScanMode::Full).unwrap();
        let v = lib.version(id).unwrap();
        assert!(v.user_override);
        assert_eq!(v.target, Some(target));
        assert_eq!(v.last_played, Some(99));
        let e = &read_manifest(&gdir).unwrap().unwrap().versions[0];
        assert!(e.user_override);
        assert_eq!(e.last_played, Some(99));
        assert_eq!(
            e.launch,
            Some(ManifestLaunch::Exe(PathBuf::from("Other.exe")))
        );
    }

    #[test]
    fn empty_pick_keeps_manifest_launch_and_engine() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe", "common/G/1/G.pck"]);
        let gdir = d.path().join("common").join("G");
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        fs::remove_file(gdir.join("1").join("G.exe")).unwrap();
        fs::remove_file(gdir.join("1").join("G.pck")).unwrap();
        make_tree(d.path(), &["common/G/1/readme.txt"]);
        lib.rescan_with(ScanMode::Full).unwrap();
        let e = &read_manifest(&gdir).unwrap().unwrap().versions[0];
        assert_eq!(e.engine, Engine::Godot);
        assert_eq!(e.launch, Some(ManifestLaunch::Exe(PathBuf::from("G.exe"))));
    }

    #[test]
    fn unreadable_version_root_is_none() {
        let d = tempdir().unwrap();
        assert!(version_root(&d.path().join("weg")).is_none());
        make_tree(d.path(), &["leeg/"]);
        assert_eq!(
            version_root(&d.path().join("leeg")).unwrap(),
            d.path().join("leeg")
        );
    }

    #[test]
    fn same_title_different_folders_stay_separate() {
        let d = tempdir().unwrap();
        make_tree(
            d.path(),
            &["common/Summertime/1/S.exe", "common/Summertime (2)/1/S.exe"],
        );
        write_manifest(&d.path().join("common/Summertime"), "Summertime", &["1"]);
        write_manifest(
            &d.path().join("common/Summertime (2)"),
            "Summertime",
            &["1"],
        );
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 2);
        let second = games
            .iter()
            .find(|g| g.versions[0].path.to_string_lossy().contains("(2)"))
            .unwrap();
        lib.mark_played(second.versions[0].id, 55).unwrap();
        let m1 = read_manifest(&d.path().join("common/Summertime"))
            .unwrap()
            .unwrap();
        let m2 = read_manifest(&d.path().join("common/Summertime (2)"))
            .unwrap()
            .unwrap();
        assert_eq!(m1.last_played, None);
        assert_eq!(m2.last_played, Some(55));
    }

    #[test]
    fn dangling_default_version_is_cleared() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let gdir = d.path().join("common").join("G");
        write_manifest(&gdir, "G", &["1"]);
        let mut m = read_manifest(&gdir).unwrap().unwrap();
        m.default_version = Some("9".into());
        fs::write(gdir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        assert_eq!(read_manifest(&gdir).unwrap().unwrap().default_version, None);
    }

    #[test]
    fn read_only_never_writes_manifest() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let mut a = open(d.path());
        a.rescan().unwrap();
        let mf = d.path().join("common").join("G").join(MANIFEST_FILE);
        let before = (
            fs::read(&mf).unwrap(),
            fs::metadata(&mf).unwrap().modified().unwrap(),
        );
        let mut b = Library::open(d.path(), "PC-B").unwrap();
        assert!(matches!(b.rescan(), Err(LibError::ReadOnly)));
        let after = (
            fs::read(&mf).unwrap(),
            fs::metadata(&mf).unwrap().modified().unwrap(),
        );
        assert_eq!(before, after);
    }

    #[test]
    fn set_default_version_round_trip() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe", "common/G/2/G.exe"]);
        let gdir = d.path().join("common").join("G");
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        let v1 = ver(&g, "1").id;
        lib.set_default_version(g.id, Some(v1)).unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.default_version_id, v1);
        assert!(g.default_pinned);
        let m = read_manifest(&gdir).unwrap().unwrap();
        assert_eq!(m.default_version.as_deref(), Some("1"));
        assert!(
            fs::read_to_string(gdir.join(MANIFEST_FILE))
                .unwrap()
                .contains("\"defaultVersion\": \"1\"")
        );
        lib.set_default_version(g.id, None).unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.default_version_id, ver(&g, "2").id);
        assert!(!g.default_pinned);
        assert_eq!(read_manifest(&gdir).unwrap().unwrap().default_version, None);
    }

    #[test]
    fn prior_index_from_legacy() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["A_v1/A.exe", "B_v1/B.exe", "B_v1/Other.exe"]);
        let mut lib = open(d.path());
        assert_eq!(lib.layout(), Layout::Legacy);
        lib.rescan().unwrap();
        let b = lib
            .games()
            .unwrap()
            .into_iter()
            .find(|g| g.title == "B")
            .unwrap();
        let t = LaunchTarget::Exe(d.path().join("B_v1").join("B.exe"));
        lib.set_launch_override(b.default_version_id, t.clone())
            .unwrap();
        lib.mark_played(b.default_version_id, 42).unwrap();
        let idx = lib.prior_index().unwrap();
        let p = &idx[&d.path().join("B_v1")];
        assert!(p.user_override);
        assert_eq!(p.target, Some(t));
        assert_eq!(p.last_played, Some(42));
        assert_eq!(lib.root(), d.path());
    }

    #[test]
    fn full_rescan_sets_size() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        fs::write(d.path().join("common/G/1/G.exe"), b"abc").unwrap();
        fs::write(d.path().join("common/G/1/data.bin"), b"12345").unwrap();
        let mut lib = open(d.path());
        lib.rescan_with(ScanMode::Full).unwrap();
        let m = read_manifest(&d.path().join("common").join("G"))
            .unwrap()
            .unwrap();
        assert_eq!(m.versions[0].size_bytes, Some(8));
    }

    fn one_game(d: &Path) -> Library {
        make_tree(d, &["common/G/1/G.exe"]);
        write_manifest(&d.join("common").join("G"), "G", &["1"]);
        let mut lib = open(d);
        lib.rescan().unwrap();
        lib
    }

    fn commit(id: &str, secs: u64, started_at: i64) -> SessionCommit {
        SessionCommit {
            session_id: id.into(),
            game_folder: "G".into(),
            version_folder: "1".into(),
            started_at,
            secs,
        }
    }

    fn manifest_g(d: &Path) -> GameManifest {
        read_manifest(&d.join("common").join("G")).unwrap().unwrap()
    }

    #[test]
    fn open_backfills_empty_meta_cache() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let gdir = d.path().join("common").join("G");
        write_manifest(&gdir, "G", &["1"]);
        {
            let mut lib = open(d.path());
            lib.rescan().unwrap();
        }
        // Manifest with tags and F95 source; the cache in the index is empty (as after the
        // migration).
        let mut m = manifest::read_manifest(&gdir).unwrap().unwrap();
        m.tags = vec!["Een".into()];
        m.sources.push(manifest::SourceLink {
            site: "f95".into(),
            url: "https://f95zone.to/threads/1/".into(),
            fetched_at: None,
            version: None,
            baseline_version: None,
        });
        fs::write(gdir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
        {
            let c = Connection::open(d.path().join(".launcher").join("library.db")).unwrap();
            c.execute("UPDATE games SET meta_json = NULL, has_f95 = 0", [])
                .unwrap();
        }
        let lib = open(d.path());
        let g = &lib.games().unwrap()[0];
        assert_eq!(g.tags, ["Een"]);
        assert!(g.has_f95);
        assert_eq!(g.sources, ["f95"]);
    }

    #[test]
    fn games_carry_update_label() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let gdir = d.path().join("common").join("G");
        write_manifest(&gdir, "G", &["1"]);
        {
            let mut lib = open(d.path());
            lib.rescan().unwrap();
        }
        let mut m = manifest::read_manifest(&gdir).unwrap().unwrap();
        m.versions[0].version = Some("0.5".into());
        m.sources.push(manifest::SourceLink {
            site: "f95".into(),
            url: "https://f95zone.to/threads/1/".into(),
            fetched_at: None,
            version: Some("v0.6".into()),
            baseline_version: None,
        });
        fs::write(gdir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
        {
            let c = Connection::open(d.path().join(".launcher").join("library.db")).unwrap();
            c.execute("UPDATE games SET meta_json = NULL", []).unwrap();
        }
        let lib = open(d.path());
        let u = lib.games().unwrap()[0].update.clone().unwrap();
        assert_eq!(u.version, "v0.6");
        assert_eq!(u.local.as_deref(), Some("0.5"));
        assert_eq!(u.site, "f95");
        assert!(update_available(&m));
    }

    #[test]
    fn migration_v3_and_cache() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let gdir = d.path().join("common").join("G");
        write_manifest(&gdir, "G", &["1"]);
        let mut m = manifest::read_manifest(&gdir).unwrap().unwrap();
        m.playtime_secs = 3600;
        m.versions[0].playtime_secs = 1200;
        fs::write(gdir.join(MANIFEST_FILE), manifest_json(&m)).unwrap();
        let dir = d.path().join(".launcher");
        fs::create_dir_all(&dir).unwrap();
        {
            let c = Connection::open(dir.join("library.db")).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(
                "ALTER TABLE versions ADD COLUMN last_played INTEGER; \
                 ALTER TABLE games ADD COLUMN folder TEXT; \
                 ALTER TABLE games ADD COLUMN default_folder TEXT; \
                 ALTER TABLE games ADD COLUMN manifest_error INTEGER NOT NULL DEFAULT 0; \
                 ALTER TABLE versions ADD COLUMN folder TEXT; \
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        let mut lib = open(d.path());
        let uv: i64 = lib
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 6);
        lib.rescan().unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.playtime_secs, 3600);
        assert_eq!(g.versions[0].playtime_secs, 1200);
        // A second scan adds nothing.
        lib.rescan_with(ScanMode::Full).unwrap();
        assert_eq!(lib.games().unwrap()[0].playtime_secs, 3600);
    }

    #[test]
    fn commit_session_adds_and_sets_last_played() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        assert_eq!(lib.games().unwrap()[0].last_played, None);
        let out = lib.commit_session(&commit("s1", 125, 1000)).unwrap();
        assert_eq!(out, CommitOutcome::Applied);
        let m = manifest_g(d.path());
        assert_eq!(m.playtime_secs, 125);
        assert_eq!(m.versions[0].playtime_secs, 125);
        assert_eq!(m.last_played, Some(1000));
        assert_eq!(m.recent_sessions, vec!["s1".to_string()]);
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.playtime_secs, 125);
        assert_eq!(g.versions[0].playtime_secs, 125);
        assert_eq!(g.last_played, Some(1000));
        // An older session does not lower lastPlayed.
        lib.commit_session(&commit("s0", 5, 500)).unwrap();
        assert_eq!(manifest_g(d.path()).last_played, Some(1000));
        assert_eq!(lib.games().unwrap()[0].playtime_secs, 130);
    }

    #[test]
    fn commit_session_is_idempotent() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let mf = d.path().join("common").join("G").join(MANIFEST_FILE);
        assert_eq!(
            lib.commit_session(&commit("s1", 125, 1000)).unwrap(),
            CommitOutcome::Applied
        );
        let before = (
            fs::read(&mf).unwrap(),
            fs::metadata(&mf).unwrap().modified().unwrap(),
        );
        assert_eq!(
            lib.commit_session(&commit("s1", 125, 1000)).unwrap(),
            CommitOutcome::AlreadyApplied
        );
        let after = (
            fs::read(&mf).unwrap(),
            fs::metadata(&mf).unwrap().modified().unwrap(),
        );
        assert_eq!(before, after);
        assert_eq!(manifest_g(d.path()).playtime_secs, 125);
        assert_eq!(lib.games().unwrap()[0].playtime_secs, 125);
        for i in 0..25 {
            lib.commit_session(&commit(&format!("x{i}"), 1, 2000 + i))
                .unwrap();
        }
        let m = manifest_g(d.path());
        assert_eq!(m.recent_sessions.len(), 20);
        assert_eq!(m.recent_sessions[0], "x5");
        assert_eq!(m.recent_sessions[19], "x24");
        assert_eq!(m.playtime_secs, 125 + 25);
    }

    #[test]
    fn commit_session_corrupt_manifest_untouched() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let mf = d.path().join("common").join("G").join(MANIFEST_FILE);
        fs::write(&mf, "{kapot").unwrap();
        assert!(matches!(
            lib.commit_session(&commit("s1", 60, 10)),
            Err(LibError::Manifest(..))
        ));
        assert_eq!(fs::read(&mf).unwrap(), b"{kapot");
        let n: i64 = lib
            .conn
            .query_row("SELECT playtime_secs FROM games", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        fs::remove_file(&mf).unwrap();
        assert!(lib.commit_session(&commit("s1", 60, 10)).is_err());
        assert!(!mf.exists());
    }

    #[test]
    fn commit_session_version_gone() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let mut c = commit("s1", 90, 10);
        c.version_folder = "verdwenen".into();
        assert_eq!(lib.commit_session(&c).unwrap(), CommitOutcome::VersionGone);
        let m = manifest_g(d.path());
        assert_eq!(m.playtime_secs, 90);
        assert_eq!(m.versions[0].playtime_secs, 0);
        assert_eq!(lib.games().unwrap()[0].playtime_secs, 90);
        // Unknown game: error, nothing written.
        let mut c = commit("s2", 1, 1);
        c.game_folder = "Nope".into();
        assert!(lib.commit_session(&c).is_err());
    }

    #[test]
    fn commit_session_matches_version_case_insensitively() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/Beta/G.exe"]);
        write_manifest(&d.path().join("common").join("G"), "G", &["Beta"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        let mut c = commit("s1", 5, 20);
        c.version_folder = "BETA".into();
        c.game_folder = "g".into();
        assert_eq!(lib.commit_session(&c).unwrap(), CommitOutcome::Applied);
        assert_eq!(manifest_g(d.path()).versions[0].playtime_secs, 5);
        assert_eq!(lib.games().unwrap()[0].versions[0].playtime_secs, 5);
    }

    #[test]
    fn play_with_roundtrip_and_read_only_refused() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let gid = lib.games().unwrap()[0].id;
        assert_eq!(lib.play_with(gid).unwrap(), None);
        lib.set_play_with(gid, Some("mtool")).unwrap();
        assert_eq!(lib.play_with(gid).unwrap(), Some(PlayWith::Mtool));
        let raw =
            fs::read_to_string(d.path().join("common").join("G").join(MANIFEST_FILE)).unwrap();
        assert!(raw.contains("\"playWith\": \"mtool\""), "{raw}");
        assert!(lib.set_play_with(gid, Some("rm -rf")).is_err());
        lib.set_play_with(gid, Some("normal")).unwrap();
        assert_eq!(lib.play_with(gid).unwrap(), None);
        let raw =
            fs::read_to_string(d.path().join("common").join("G").join(MANIFEST_FILE)).unwrap();
        assert!(!raw.contains("playWith"), "{raw}");
        lib.set_play_with(gid, Some("mtool")).unwrap();
        let mut ro = Library::open(d.path(), "PC-B").unwrap();
        assert!(ro.read_only());
        assert!(matches!(
            ro.set_play_with(gid, None),
            Err(LibError::ReadOnly)
        ));
        assert_eq!(ro.play_with(gid).unwrap(), Some(PlayWith::Mtool));
    }

    #[test]
    fn dismiss_hint_is_stored_in_game_json_and_keeps_other_fields() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let gid = lib.games().unwrap()[0].id;
        let path = d.path().join("common").join("G").join(MANIFEST_FILE);
        lib.set_play_with(gid, Some("mtool")).unwrap();
        assert!(lib.dismiss_hint(gid, "bogus").is_err());
        lib.dismiss_hint(gid, "jpLocale").unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"jpLocaleDismissed\": true"), "{raw}");
        assert!(!raw.contains("mtoolDismissed"), "{raw}");
        assert!(raw.contains("\"playWith\": \"mtool\""), "{raw}");
        lib.dismiss_hint(gid, "mtool").unwrap();
        let h = read_manifest(path.parent().unwrap())
            .unwrap()
            .unwrap()
            .hints
            .unwrap();
        assert!(h.jp_locale_dismissed && h.mtool_dismissed);
        // Read-only: refused, file unchanged.
        let before = fs::read_to_string(&path).unwrap();
        let mut ro = Library::open(d.path(), "PC-B").unwrap();
        assert!(ro.read_only());
        assert!(matches!(
            ro.dismiss_hint(gid, "jpLocale"),
            Err(LibError::ReadOnly)
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn play_with_jp_locale_roundtrip_and_old_files_still_load() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let gid = lib.games().unwrap()[0].id;
        lib.set_play_with(gid, Some("jpLocale")).unwrap();
        assert_eq!(lib.play_with(gid).unwrap(), Some(PlayWith::JpLocale));
        let path = d.path().join("common").join("G").join(MANIFEST_FILE);
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"playWith\": \"jpLocale\""), "{raw}");
        // An existing file with "mtool" keeps working.
        fs::write(&path, raw.replace("jpLocale", "mtool")).unwrap();
        assert_eq!(lib.play_with(gid).unwrap(), Some(PlayWith::Mtool));
    }

    #[test]
    fn save_override_and_title() {
        let d = tempdir().unwrap();
        let mut lib = one_game(d.path());
        let gid = lib.games().unwrap()[0].id;
        let mf = d.path().join("common").join("G").join(MANIFEST_FILE);
        assert_eq!(lib.save_override(gid).unwrap(), None);
        lib.set_save_override(gid, Some("%APPDATA%\\RenPy\\X".into()))
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&fs::read(&mf).unwrap()).unwrap();
        assert_eq!(v["saveDirOverride"], "%APPDATA%\\RenPy\\X");
        assert_eq!(
            lib.save_override(gid).unwrap().as_deref(),
            Some("%APPDATA%\\RenPy\\X")
        );
        for bad in [
            "relatief\\pad",
            "%NOPE%\\x",
            "%APPDATA%\\..\\x",
            "%APPDATA%\\a\u{0}b",
            "%APPDATA%\\a\nb",
        ] {
            assert!(
                lib.set_save_override(gid, Some(bad.into())).is_err(),
                "{bad}"
            );
        }
        let long = format!("C:\\{}", "a".repeat(1100));
        assert!(lib.set_save_override(gid, Some(long)).is_err());
        lib.set_save_override(gid, Some("  C:\\Saves\\X  ".into()))
            .unwrap();
        assert_eq!(
            lib.save_override(gid).unwrap().as_deref(),
            Some("C:\\Saves\\X")
        );
        lib.set_save_override(gid, None).unwrap();
        assert_eq!(lib.save_override(gid).unwrap(), None);
        assert!(manifest_g(d.path()).save_dir_override.is_none());

        assert!(lib.set_title(gid, "  ").is_err());
        assert!(lib.set_title(gid, "a\u{7}b").is_err());
        assert!(lib.set_title(gid, "a\u{202E}b").is_err());
        assert!(lib.set_title(gid, "a\u{2067}b").is_err());
        assert!(lib.set_title(gid, &"x".repeat(201)).is_err());
        lib.set_title(gid, "  Love and Ledger \u{2013} Weimar ")
            .unwrap();
        let g = lib.games().unwrap().remove(0);
        assert_eq!(g.title, "Love and Ledger \u{2013} Weimar");
        assert!(d.path().join("common").join("G").is_dir());
        assert_eq!(
            manifest_g(d.path()).title,
            "Love and Ledger \u{2013} Weimar"
        );
        assert!(
            manifest_g(d.path())
                .user_edited
                .iter()
                .any(|f| f == "title")
        );
        // A rescan keeps the new title.
        lib.rescan_with(ScanMode::Full).unwrap();
        assert_eq!(
            lib.games().unwrap()[0].title,
            "Love and Ledger \u{2013} Weimar"
        );

        let mut ro = Library::open(d.path(), "PC-B").unwrap();
        assert!(ro.read_only());
        assert!(matches!(ro.set_title(gid, "X"), Err(LibError::ReadOnly)));
        assert!(matches!(
            ro.set_save_override(gid, None),
            Err(LibError::ReadOnly)
        ));
        assert!(matches!(
            ro.commit_session(&commit("s", 1, 1)),
            Err(LibError::ReadOnly)
        ));
    }

    #[test]
    fn locate_version_organized_only() {
        let d = tempdir().unwrap();
        let lib = one_game(d.path());
        let g = lib.games().unwrap().remove(0);
        let loc = lib.locate_version(g.versions[0].id).unwrap().unwrap();
        let gdir = d.path().join("common").join("G");
        assert_eq!(loc.game_id, g.id);
        assert_eq!(loc.game_dir, gdir);
        assert_eq!(loc.game_folder, "G");
        assert_eq!(loc.version_folder, "1");
        assert_eq!(loc.version_root, g.versions[0].path);
        assert_eq!(loc.title, "G");
        assert_eq!(lib.game_dir(g.id).unwrap(), Some(gdir));
        assert_eq!(
            lib.version_id_by_folder("G", "1").unwrap(),
            Some(g.versions[0].id)
        );
        assert_eq!(lib.version_id_by_folder("G", "2").unwrap(), None);
        assert_eq!(lib.game_id_by_folder("g").unwrap(), Some(g.id));
        assert_eq!(lib.manifest_of(g.id).unwrap().unwrap().title, "G");

        let d2 = tempdir().unwrap();
        make_tree(d2.path(), &["A_v1/A.exe"]);
        let mut legacy = open(d2.path());
        legacy.rescan().unwrap();
        let g = legacy.games().unwrap().remove(0);
        assert_eq!(legacy.layout(), Layout::Legacy);
        assert_eq!(legacy.locate_version(g.versions[0].id).unwrap(), None);
        assert_eq!(legacy.game_dir(g.id).unwrap(), None);
    }

    #[test]
    fn title_case_change_in_manifest_propagates() {
        let d = tempdir().unwrap();
        make_tree(d.path(), &["common/G/1/G.exe"]);
        let gdir = d.path().join("common").join("G");
        write_manifest(&gdir, "love and ledger", &["1"]);
        let mut lib = open(d.path());
        lib.rescan().unwrap();
        assert_eq!(lib.games().unwrap()[0].title, "love and ledger");
        write_manifest(&gdir, "Love And Ledger", &["1"]);
        lib.rescan().unwrap();
        let games = lib.games().unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Love And Ledger");
    }

    #[test]
    fn newest_folder_order() {
        use crate::manifest::ManifestVersion;
        let ver = |folder: &str, v: Option<&str>, added: i64| ManifestVersion {
            folder: folder.into(),
            version: v.map(Into::into),
            label: None,
            engine: Engine::Unknown,
            launch: None,
            user_override: false,
            added_at: added,
            size_bytes: None,
            last_played: None,
            original_name: None,
            source_archive: None,
            file_count: None,
            playtime_secs: 0,
            extra: Default::default(),
        };
        let mut m = new_manifest("G");
        m.versions = vec![
            ver("a", None, 5),
            ver("b", Some("0.9"), 1),
            ver("c", Some("0.10"), 2),
        ];
        assert_eq!(newest_folder(&m).unwrap().folder, "c");
        m.versions = vec![ver("a", None, 5), ver("b", None, 9), ver("c", None, 2)];
        assert_eq!(newest_folder(&m).unwrap().folder, "b");
        m.versions.clear();
        assert!(newest_folder(&m).is_none());
    }
}
