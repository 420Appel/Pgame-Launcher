use crate::model::{Engine, LaunchTarget};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "game.json";
pub const MANIFEST_SCHEMA: u32 = 1;

/// Tips the user dismissed for good. Unknown keys are kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hints {
    /// "Don't show again" for the Japanese locale suggestion.
    #[serde(default, skip_serializing_if = "is_false")]
    pub jp_locale_dismissed: bool,
    /// "Don't show again" for the MTool suggestion.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mtool_dismissed: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Which tip is meant (`"jpLocale"` or `"mtool"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintKind {
    JpLocale,
    Mtool,
}

impl HintKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "jpLocale" => Some(Self::JpLocale),
            "mtool" => Some(Self::Mtool),
            _ => None,
        }
    }
}

impl Hints {
    pub fn dismissed(&self, kind: HintKind) -> bool {
        match kind {
            HintKind::JpLocale => self.jp_locale_dismissed,
            HintKind::Mtool => self.mtool_dismissed,
        }
    }
}

/// Launch mode of a game (absent in `game.json` = just start).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayWith {
    /// Via MTool (`"mtool"`).
    #[serde(rename = "mtool")]
    Mtool,
    /// Via Locale Emulator with a Japanese locale (`"jpLocale"`).
    #[serde(rename = "jpLocale")]
    JpLocale,
}

impl PlayWith {
    /// Reads the text from the UI: `None`, empty or `"normal"` is just starting (`Ok(None)`); an
    /// unknown text is `Err(())`.
    #[allow(clippy::result_unit_err)]
    pub fn parse(mode: Option<&str>) -> Result<Option<PlayWith>, ()> {
        match mode.map(str::trim) {
            None | Some("") | Some("normal") => Ok(None),
            Some("mtool") => Ok(Some(PlayWith::Mtool)),
            Some("jpLocale") => Ok(Some(PlayWith::JpLocale)),
            Some(_) => Err(()),
        }
    }
}

/// An unknown `playWith` (from a newer version) counts as "just start" instead of rejecting the
/// whole `game.json`.
fn lenient_play_with<'de, D>(d: D) -> Result<Option<PlayWith>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(
        v.and_then(|v| match serde_json::from_value::<PlayWith>(v.clone()) {
            Ok(p) => Some(p),
            Err(_) => {
                eprintln!("game.json: onbekende playWith {v} genegeerd (gewoon starten)");
                None
            }
        }),
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameManifest {
    pub schema: u32,
    pub id: String,
    pub title: String,
    pub versions: Vec<ManifestVersion>,
    #[serde(default)]
    pub default_version: Option<String>,
    #[serde(default)]
    pub save_dir_override: Option<PathBuf>,
    #[serde(default)]
    pub sources: Vec<SourceLink>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub developer: Option<String>,
    #[serde(default)]
    pub last_played: Option<i64>,
    #[serde(default)]
    pub playtime_secs: u64,
    pub added_at: i64,
    /// Last <= 20 recorded session ids (oldest first); makes `commit_session` idempotent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_sessions: Vec<String>,
    /// Fields (`description`, `tags`, `developer`) the user edited themselves; scrapers never
    /// overwrite those.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_edited: Vec<String>,
    /// Images downloaded by the launcher in `_media\`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_status: Option<MetaStatus>,
    /// Latest version according to the linked site (only if it can be read as a version).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    /// Default launch mode: `"mtool"` or `"jpLocale"` (absent = just start).
    #[serde(
        default,
        deserialize_with = "lenient_play_with",
        skip_serializing_if = "Option::is_none"
    )]
    pub play_with: Option<PlayWith>,
    /// Dismissed tips (`hints.jpLocaleDismissed`, `hints.mtoolDismissed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hints: Option<Hints>,
    /// Alternative titles (e.g. the original Japanese title).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alt_titles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    /// Rating 0-100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_rating: Option<String>,
    /// IDs at other sites (`rj`, `vndb`, `egs`, `fanza`, `bangumi`, `sgdb`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub external_ids: BTreeMap<String, String>,
    /// Origin per field: field name -> site id that set the value.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_sources: BTreeMap<String, String>,
    /// Origin per tag: site id -> the tags that site contributed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tag_sources: BTreeMap<String, Vec<String>>,
    /// Unknown fields are kept.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// File names (relative to `_media\`) of the own, downloaded images. Only these files may the
/// launcher ever delete from `_media\`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Media {
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub screenshots: Vec<String>,
    /// Source URL of `cover`: unchanged and file present = do not download again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    /// Source URLs of `screenshots` (same order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshot_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetaState {
    Linked,
    NeedsChoice,
    NotFound,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaStatus {
    pub state: MetaState,
    pub checked_at: i64,
    #[serde(default)]
    pub message: Option<String>,
    /// The user removed the link themselves: do not search again automatically.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unlinked: bool,
    /// Sites whose link the user removed themselves while other sources remained (now only `f95`):
    /// that site is not linked again automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlinked_sites: Vec<String>,
    /// Errors of the supplementary round (dlsite, vndb, ...); separate from `message` so that round
    /// does not overwrite or clear the main source's message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrich_message: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Maximum number of stored session ids in `recentSessions`.
pub const RECENT_SESSIONS_MAX: usize = 20;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestVersion {
    pub folder: String,
    pub version: Option<String>,
    pub label: Option<String>,
    pub engine: Engine,
    #[serde(default)]
    pub launch: Option<ManifestLaunch>,
    #[serde(default)]
    pub user_override: bool,
    pub added_at: i64,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub last_played: Option<i64>,
    #[serde(default)]
    pub original_name: Option<String>,
    /// Archive this version comes from, relative to the library (e.g. `archive\2026-11-30\X.rar`).
    #[serde(default)]
    pub source_archive: Option<String>,
    /// Number of files at placement.
    #[serde(default)]
    pub file_count: Option<u64>,
    /// Play time of this version in seconds (absent = 0).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub playtime_secs: u64,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Path relative to the version folder (e.g. `bin\Game.exe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "path", rename_all = "camelCase")]
pub enum ManifestLaunch {
    Exe(PathBuf),
    Html(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceLink {
    pub site: String,
    pub url: String,
    /// Moment (unix seconds) at which the metadata of this site was fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    /// Version this site mentioned at the last refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Version of the site when the link was made or at the last import of a local version; basis
    /// for the "different version" label with non-comparable numbering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_version: Option<String>,
}

/// Phase 1 data of one version, key = old game root path.
#[derive(Debug, Clone, PartialEq)]
pub struct PriorVersion {
    pub target: Option<LaunchTarget>,
    pub user_override: bool,
    pub last_played: Option<i64>,
    pub added_at: i64,
}
pub type PriorIndex = std::collections::HashMap<PathBuf, PriorVersion>;

pub fn new_game_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `Ok(None)` if the file is missing; broken -> `Err(InvalidData)`.
pub fn read_manifest(game_dir: &Path) -> std::io::Result<Option<GameManifest>> {
    let text = match std::fs::read_to_string(game_dir.join(MANIFEST_FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Pretty JSON, ends with `\n`.
pub fn to_json(m: &GameManifest) -> String {
    let mut s = serde_json::to_string_pretty(m).expect("manifest is serialiseerbaar");
    s.push('\n');
    s
}

/// `None` if the target falls outside the version folder.
pub fn launch_to_manifest(version_dir: &Path, t: &LaunchTarget) -> Option<ManifestLaunch> {
    match t {
        LaunchTarget::Exe(p) => p
            .strip_prefix(version_dir)
            .ok()
            .map(|r| ManifestLaunch::Exe(r.to_path_buf())),
        LaunchTarget::Html(p) => p
            .strip_prefix(version_dir)
            .ok()
            .map(|r| ManifestLaunch::Html(r.to_path_buf())),
    }
}

pub fn launch_from_manifest(version_dir: &Path, l: &ManifestLaunch) -> LaunchTarget {
    match l {
        ManifestLaunch::Exe(p) => LaunchTarget::Exe(version_dir.join(p)),
        ManifestLaunch::Html(p) => LaunchTarget::Html(version_dir.join(p)),
    }
}

/// Normalizes a manifest for comparison: fields derived by the launcher (`sizeBytes`, `engine`,
/// non-override `launch`) are dropped; user data stays.
fn user_data_view(json: &str) -> Option<serde_json::Value> {
    let mut v: serde_json::Value = serde_json::from_str(json).ok()?;
    let versions = v.get_mut("versions")?.as_array_mut()?;
    for ver in versions {
        let o = ver.as_object_mut()?;
        o.remove("sizeBytes");
        o.remove("engine");
        let user_override = o
            .get("userOverride")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if !user_override {
            o.remove("launch");
        }
    }
    Some(v)
}

/// Are two manifests equal on all user data? Fields derived by the launcher (`sizeBytes`, `engine`,
/// `launch` without `userOverride`) do not count; unreadable = not equal.
pub fn same_user_data(a_json: &str, b_json: &str) -> bool {
    match (user_data_view(a_json), user_data_view(b_json)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> GameManifest {
        GameManifest {
            schema: MANIFEST_SCHEMA,
            id: "id-1".into(),
            title: "Game".into(),
            versions: vec![ManifestVersion {
                folder: "1.0".into(),
                version: Some("1.0".into()),
                label: Some("Demo".into()),
                engine: Engine::RenPy,
                launch: Some(ManifestLaunch::Exe(PathBuf::from("bin\\G.exe"))),
                user_override: true,
                added_at: 5,
                size_bytes: Some(10),
                last_played: Some(7),
                original_name: Some("Game[1.0]".into()),
                source_archive: None,
                file_count: None,
                playtime_secs: 0,
                extra: Default::default(),
            }],
            default_version: Some("1.0".into()),
            save_dir_override: Some(PathBuf::from("D:\\saves")),
            sources: vec![SourceLink {
                site: "x".into(),
                url: "https://x".into(),
                fetched_at: Some(3),
                version: None,
                baseline_version: None,
            }],
            tags: vec!["a".into()],
            description: Some("d".into()),
            developer: Some("dev".into()),
            last_played: Some(9),
            playtime_secs: 12,
            added_at: 1,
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

    #[test]
    fn round_trip() {
        let m = full();
        let json = to_json(&m);
        assert!(json.ends_with('\n'));
        assert!(json.contains("\"schema\": 1"));
        for k in [
            "defaultVersion",
            "lastPlayed",
            "userOverride",
            "originalName",
        ] {
            assert!(json.contains(&format!("\"{k}\"")), "{k}");
        }
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            v["versions"][0]["launch"],
            serde_json::json!({"kind": "exe", "path": "bin\\G.exe"})
        );
        let back: GameManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn unknown_fields_preserved() {
        let src = r#"{"schema":1,"id":"i","title":"T","versions":[],"addedAt":1,"futureField":42}"#;
        let m: GameManifest = serde_json::from_str(src).unwrap();
        assert!(to_json(&m).contains("\"futureField\": 42"));
    }

    #[test]
    fn read_missing_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert!(read_manifest(d.path()).unwrap().is_none());
    }

    #[test]
    fn read_ok_and_corrupt() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(MANIFEST_FILE), to_json(&full())).unwrap();
        assert_eq!(read_manifest(d.path()).unwrap().unwrap().title, "Game");
        std::fs::write(d.path().join(MANIFEST_FILE), "{kapot").unwrap();
        let e = read_manifest(d.path()).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn new_ids_are_unique_uuids() {
        let (a, b) = (new_game_id(), new_game_id());
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
    }

    #[test]
    fn launch_relative() {
        let dir = PathBuf::from("C:\\L\\common\\G\\1");
        let abs = dir.join("bin").join("G.exe");
        let rel = launch_to_manifest(&dir, &LaunchTarget::Exe(abs.clone())).unwrap();
        assert_eq!(rel, ManifestLaunch::Exe(PathBuf::from("bin\\G.exe")));
        assert_eq!(launch_from_manifest(&dir, &rel), LaunchTarget::Exe(abs));
        let html = launch_to_manifest(&dir, &LaunchTarget::Html(dir.join("index.html"))).unwrap();
        assert_eq!(html, ManifestLaunch::Html(PathBuf::from("index.html")));
        assert!(
            launch_to_manifest(&dir, &LaunchTarget::Exe(PathBuf::from("C:\\Other\\G.exe")))
                .is_none()
        );
    }

    fn val(m: &GameManifest) -> String {
        to_json(m)
    }

    #[test]
    fn unknown_engine_and_play_with_still_load() {
        let json = r#"{"schema":1,"id":"x","title":"T","playWith":"somethingElse","addedAt":1,
            "versions":[{"folder":"1.0","engine":"futureEngine","userOverride":false,"addedAt":1}]}"#;
        let m: GameManifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.versions[0].engine, Engine::Unknown);
        assert_eq!(m.play_with, None);
        // A known value and a non-text value.
        let ok: GameManifest =
            serde_json::from_str(&json.replace("somethingElse", "jpLocale")).unwrap();
        assert_eq!(ok.play_with, Some(PlayWith::JpLocale));
        let odd: GameManifest =
            serde_json::from_str(&json.replace("\"somethingElse\"", "42")).unwrap();
        assert_eq!(odd.play_with, None);
    }

    #[test]
    fn same_user_data_ignores_derived_fields() {
        let mut a = full();
        a.versions[0].user_override = false;
        let mut b = a.clone();
        b.versions[0].size_bytes = Some(999_999);
        b.versions[0].engine = Engine::Unknown;
        b.versions[0].launch = Some(ManifestLaunch::Exe("other.exe".into()));
        assert!(same_user_data(&val(&a), &val(&b)));
    }

    #[test]
    fn same_user_data_detects_user_changes() {
        let a = full();
        let check = |f: &dyn Fn(&mut GameManifest)| {
            let mut b = a.clone();
            f(&mut b);
            assert!(!same_user_data(&val(&a), &val(&b)));
        };
        check(&|m| m.last_played = Some(12345));
        check(&|m| m.versions[0].last_played = Some(12345));
        check(&|m| m.playtime_secs += 1);
        check(&|m| m.default_version = Some("x".into()));
        check(&|m| m.title = "Anders".into());
        check(&|m| m.tags.push("t".into()));
        check(&|m| m.description = Some("e".into()));
        check(&|m| m.developer = Some("d".into()));
        check(&|m| m.save_dir_override = Some("saves".into()));
        check(&|m| {
            m.sources.push(SourceLink {
                site: "s".into(),
                url: "u".into(),
                fetched_at: None,
                version: None,
                baseline_version: None,
            })
        });
        check(&|m| {
            m.extra.insert("x".into(), serde_json::json!(1));
        });
        // A launch override is user data.
        let mut o = a.clone();
        o.versions[0].user_override = true;
        o.versions[0].launch = Some(ManifestLaunch::Exe("a.exe".into()));
        let mut o2 = o.clone();
        o2.versions[0].launch = Some(ManifestLaunch::Exe("b.exe".into()));
        assert!(!same_user_data(&val(&o), &val(&o2)));
        assert!(!same_user_data("kapot", &val(&a)));
    }

    #[test]
    fn old_manifest_without_new_fields_loads() {
        let src = r#"{"schema":1,"id":"i","title":"T","addedAt":1,"versions":[
            {"folder":"1","version":"1","label":null,"engine":"unknown","addedAt":2}]}"#;
        let m: GameManifest = serde_json::from_str(src).unwrap();
        assert_eq!(m.versions[0].source_archive, None);
        assert_eq!(m.versions[0].file_count, None);
        let mut m = full();
        m.versions[0].source_archive = Some(r"archive\2026-11-30\G v0.9.rar".into());
        m.versions[0].file_count = Some(42);
        let json = to_json(&m);
        assert!(json.contains("\"sourceArchive\""));
        assert!(json.contains("\"fileCount\""));
        assert_eq!(serde_json::from_str::<GameManifest>(&json).unwrap(), m);
    }

    #[test]
    fn metadata_fields_round_trip_and_stay_absent_when_empty() {
        let plain = to_json(&full());
        for k in ["userEdited", "media", "metaStatus", "latestVersion"] {
            assert!(!plain.contains(&format!("\"{k}\"")), "{k}");
        }
        let mut m = full();
        m.user_edited = vec!["description".into()];
        m.media = Some(Media {
            cover: Some("cover-1.png".into()),
            screenshots: vec!["shot-01-1.jpg".into()],
            ..Default::default()
        });
        m.meta_status = Some(MetaStatus {
            state: MetaState::NeedsChoice,
            checked_at: 9,
            message: None,
            unlinked: false,
            unlinked_sites: Vec::new(),
            enrich_message: None,
        });
        m.latest_version = Some("1.5".into());
        let json = to_json(&m);
        assert!(json.contains("\"state\": \"needsChoice\""));
        assert!(json.contains("\"checkedAt\": 9"));
        assert!(json.contains("\"fetchedAt\": 3"));
        assert_eq!(serde_json::from_str::<GameManifest>(&json).unwrap(), m);
    }

    #[test]
    fn old_manifest_round_trips_unchanged() {
        let old = r#"{"schema":1,"id":"i","title":"T","versions":[
            {"folder":"1","version":"1","label":null,"engine":"unknown","launch":null,
             "userOverride":false,"addedAt":2,"sizeBytes":null,"lastPlayed":null,
             "originalName":null,"sourceArchive":null,"fileCount":null}],
            "defaultVersion":null,"saveDirOverride":null,"sources":[],"tags":[],
            "description":null,"developer":null,"lastPlayed":null,"playtimeSecs":5,"addedAt":1}"#;
        let m: GameManifest = serde_json::from_str(old).unwrap();
        assert!(m.recent_sessions.is_empty());
        assert_eq!(m.versions[0].playtime_secs, 0);
        let json = to_json(&m);
        assert!(same_user_data(old, &json));
        assert!(!json.contains("\"recentSessions\""));
        assert!(!json.contains("\"playtimeSecs\": 0"));
        assert_eq!(
            json.matches("playtimeSecs").count(),
            1,
            "alleen het game-totaal"
        );

        let mut m = full();
        m.versions[0].playtime_secs = 1200;
        m.recent_sessions = vec!["a".into(), "b".into()];
        let json = to_json(&m);
        assert!(json.contains("\"recentSessions\""));
        assert_eq!(json.matches("playtimeSecs").count(), 2);
        assert_eq!(serde_json::from_str::<GameManifest>(&json).unwrap(), m);
        assert_eq!(RECENT_SESSIONS_MAX, 20);
    }
}
