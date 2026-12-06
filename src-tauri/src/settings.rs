use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = "settings.json";

/// All metadata sources, in order of preference.
pub const SOURCE_IDS: [&str; 10] = [
    "f95", "kimochi", "otomi", "ryuu", "dlsite", "vndb", "egs", "fanza", "bangumi", "sgdb",
];

/// Default on/off per source (phase 6, spec §5.5). `f95` is only a placeholder here: the actual
/// behavior follows `f95_enabled` (on after a successful login).
pub fn default_sources() -> BTreeMap<String, bool> {
    SOURCE_IDS
        .iter()
        .map(|id| {
            (
                id.to_string(),
                !matches!(*id, "f95" | "egs" | "fanza" | "bangumi" | "sgdb"),
            )
        })
        .collect()
}

/// Allowed icons for saved filters (lucide names).
pub const FILTER_ICONS: [&str; 16] = [
    "tag", "star", "heart", "flame", "bookmark", "gamepad", "sparkles", "crown", "ghost", "moon",
    "sun", "zap", "flag", "clock", "trophy", "book",
];

const MAX_FILTERS: usize = 14;
const MAX_FILTER_NAME: usize = 40;
const MAX_FILTER_QUERY: usize = 500;

/// A saved search (per PC, in `settings.json`; never in the library).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SavedFilter {
    pub name: String,
    pub query: String,
    pub icon: String,
}

/// Valid layout (`steam`/`ubiquity`).
pub fn parse_layout(v: &str) -> Option<&'static str> {
    match v {
        "steam" => Some("steam"),
        "ubiquity" => Some("ubiquity"),
        _ => None,
    }
}

/// Valid tile shape (`portrait`/`square`).
pub fn parse_tile_shape(v: &str) -> Option<&'static str> {
    match v {
        "portrait" => Some("portrait"),
        "square" => Some("square"),
        _ => None,
    }
}

fn fix_icon(icon: &str) -> String {
    if FILTER_ICONS.contains(&icon) {
        icon.to_string()
    } else {
        "tag".to_string()
    }
}

/// Checks one filter against those already accepted; `None` if invalid or duplicate.
fn clean_one(f: SavedFilter, seen: &[SavedFilter]) -> Option<SavedFilter> {
    let name = f.name.trim().to_string();
    let len = name.chars().count();
    if len == 0 || len > MAX_FILTER_NAME || f.query.chars().count() > MAX_FILTER_QUERY {
        return None;
    }
    let lower = name.to_lowercase();
    if seen.iter().any(|o| o.name.to_lowercase() == lower) {
        return None;
    }
    Some(SavedFilter {
        name,
        query: f.query,
        icon: fix_icon(&f.icon),
    })
}

/// Strict check for the command: cleans up names and refuses invalid lists.
pub fn sanitize_filters(list: Vec<SavedFilter>) -> Result<Vec<SavedFilter>, String> {
    let invalid = || crate::i18n::tr("settings.filter_invalid", &[]);
    if list.len() > MAX_FILTERS {
        return Err(invalid());
    }
    let mut out: Vec<SavedFilter> = Vec::with_capacity(list.len());
    for f in list {
        let c = clean_one(f, &out).ok_or_else(invalid)?;
        out.push(c);
    }
    Ok(out)
}

/// Lenient variant for `load`: invalid items are dropped, list truncated to 14.
fn sanitize_filters_lenient(list: Vec<SavedFilter>) -> Vec<SavedFilter> {
    let mut out: Vec<SavedFilter> = Vec::new();
    for f in list {
        if out.len() >= MAX_FILTERS {
            break;
        }
        if let Some(c) = clean_one(f, &out) {
            out.push(c);
        }
    }
    out
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub library_path: Option<PathBuf>,
    /// Target folder of the last reorganization (contains the journal).
    pub organizer_target: Option<PathBuf>,
    /// Automatically clean up archived archives after `archive_days` days.
    pub auto_delete_archives: bool,
    pub archive_days: u32,
    /// Move dragged or chosen archive files to `archive\` after a successful import.
    pub move_dropped_archives: bool,
    /// Start the launcher with Windows.
    pub autostart: bool,
    /// `None` = automatic (bundled 7-Zip).
    pub seven_zip_path: Option<PathBuf>,
    pub tray_hint_shown: bool,
    /// Interface language (`nl`/`en`); `None` = not chosen yet (then Windows language).
    pub language: Option<String>,
    /// Automatically search metadata for newly imported games.
    pub auto_metadata: bool,
    /// Use F95Zone for metadata (changed after a successful login; never the username).
    pub f95_enabled: bool,
    /// On/off per source (keys from `SOURCE_IDS`); missing keys get the default.
    pub sources: BTreeMap<String, bool>,
    /// Personal SteamGridDB key; without a key that source is unusable. Never log.
    pub sgdb_api_key: Option<String>,
    /// Optional Bangumi token. Never log.
    pub bangumi_token: Option<String>,
    /// VNDB: include tags from the "ero" category (on by default).
    pub vndb_ero_tags: bool,
    /// Own archive passwords (public site passwords), tried after the built-in ones.
    pub archive_passwords: Vec<String>,
    /// Layout: `steam` (default) or `ubiquity`.
    pub layout: String,
    /// Tile shape of the Ubiquity layout: `portrait` (2:3, default) or `square`.
    pub tile_shape: String,
    /// Saved filters (max. 14).
    pub saved_filters: Vec<SavedFilter>,
    /// Folder of MTool (contains `Tool\MTool.exe`); per PC.
    pub mtool_path: Option<String>,
    /// Folder of Locale Emulator (contains `LEProc.exe`, `LoaderDll.dll`, `LocaleEmulator.dll`,
    /// `LECommonLibrary.dll`); per PC.
    pub locale_emu_path: Option<String>,
}

impl Settings {
    /// Is the source on? F95Zone follows `f95_enabled`; the rest the `sources` table (with the
    /// default value for missing keys).
    pub fn source_enabled(&self, id: &str) -> bool {
        if id == "f95" {
            return self.f95_enabled;
        }
        self.sources
            .get(id)
            .copied()
            .or_else(|| default_sources().get(id).copied())
            .unwrap_or(false)
    }
}

/// Debug never shows keys and tokens.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mask = |o: &Option<String>| o.as_ref().map(|_| "***");
        f.debug_struct("Settings")
            .field("library_path", &self.library_path)
            .field("organizer_target", &self.organizer_target)
            .field("auto_delete_archives", &self.auto_delete_archives)
            .field("archive_days", &self.archive_days)
            .field("move_dropped_archives", &self.move_dropped_archives)
            .field("autostart", &self.autostart)
            .field("seven_zip_path", &self.seven_zip_path)
            .field("tray_hint_shown", &self.tray_hint_shown)
            .field("language", &self.language)
            .field("auto_metadata", &self.auto_metadata)
            .field("f95_enabled", &self.f95_enabled)
            .field("sources", &self.sources)
            .field("sgdb_api_key", &mask(&self.sgdb_api_key))
            .field("bangumi_token", &mask(&self.bangumi_token))
            .field("archive_passwords", &self.archive_passwords.len())
            .field("layout", &self.layout)
            .field("tile_shape", &self.tile_shape)
            .field("saved_filters", &self.saved_filters.len())
            .field("mtool_path", &self.mtool_path)
            .field("locale_emu_path", &self.locale_emu_path)
            .finish()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            library_path: None,
            organizer_target: None,
            auto_delete_archives: false,
            archive_days: 30,
            move_dropped_archives: true,
            autostart: true,
            seven_zip_path: None,
            tray_hint_shown: false,
            language: None,
            auto_metadata: true,
            f95_enabled: false,
            sources: default_sources(),
            sgdb_api_key: None,
            bangumi_token: None,
            vndb_ero_tags: true,
            archive_passwords: Vec::new(),
            layout: "steam".into(),
            tile_shape: "portrait".into(),
            saved_filters: Vec::new(),
            mtool_path: None,
            locale_emu_path: None,
        }
    }
}

/// Reads the settings; a missing or broken file gives the default values.
pub fn load(dir: &Path) -> Settings {
    let mut s: Settings = fs::read_to_string(dir.join(FILE_NAME))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    s.archive_days = s.archive_days.max(1);
    if !matches!(s.layout.as_str(), "steam" | "ubiquity") {
        s.layout = "steam".into();
    }
    if !matches!(s.tile_shape.as_str(), "portrait" | "square") {
        s.tile_shape = "portrait".into();
    }
    s.saved_filters = sanitize_filters_lenient(std::mem::take(&mut s.saved_filters));
    // An old or partial file: missing sources get their default value.
    for (id, on) in default_sources() {
        s.sources.entry(id).or_insert(on);
    }
    s
}

pub fn save(dir: &Path, s: &Settings) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let json = serde_json::to_string_pretty(s).map_err(io::Error::other)?;
    fs::write(dir.join(FILE_NAME), json)
}

/// Default folder for settings: `%APPDATA%\PgameLauncher`, in portable mode `<exe folder>\data`.
pub fn default_dir() -> Option<PathBuf> {
    crate::paths::current().map(|r| r.settings_dir.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn empty_dir_gives_default() {
        let d = tempdir().unwrap();
        assert_eq!(load(d.path()).library_path, None);
    }

    #[test]
    fn corrupt_file_gives_default() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), "{kapot").unwrap();
        assert_eq!(load(d.path()), Settings::default());
    }

    #[test]
    fn round_trip() {
        let d = tempdir().unwrap();
        let s = Settings {
            library_path: Some(PathBuf::from(r"D:\Games\Bieb [x]")),
            organizer_target: Some(PathBuf::from(r"D:\Games\Nieuw")),
            ..Settings::default()
        };
        save(&d.path().join("sub"), &s).unwrap();
        assert_eq!(load(&d.path().join("sub")), s);
    }

    #[test]
    fn oude_settings_zonder_organizer_target_laadt() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), r#"{"libraryPath":"D:\\x"}"#).unwrap();
        let s = load(d.path());
        assert_eq!(s.library_path, Some(PathBuf::from(r"D:\x")));
        assert_eq!(s.organizer_target, None);
    }

    #[test]
    fn old_settings_get_import_defaults() {
        let d = tempdir().unwrap();
        for body in [r#"{"libraryPath":"D:\\x"}"#, "{}"] {
            fs::write(d.path().join(FILE_NAME), body).unwrap();
            let s = load(d.path());
            assert_eq!(s.archive_days, 30);
            assert!(s.autostart);
            assert!(!s.auto_delete_archives);
            assert!(!s.tray_hint_shown);
            assert_eq!(s.seven_zip_path, None);
        }
    }

    #[test]
    fn move_dropped_archives_defaults_on_and_round_trips() {
        let d = tempdir().unwrap();
        for body in [r#"{"libraryPath":"D:\x"}"#, "{}"] {
            fs::write(d.path().join(FILE_NAME), body).unwrap();
            assert!(load(d.path()).move_dropped_archives);
        }
        fs::write(d.path().join(FILE_NAME), r#"{"moveDroppedArchives":false}"#).unwrap();
        assert!(!load(d.path()).move_dropped_archives);
    }

    #[test]
    fn language_defaults_to_none_and_round_trips() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), r#"{"libraryPath":"D:\\x"}"#).unwrap();
        assert_eq!(load(d.path()).language, None);
        let s = Settings {
            language: Some("en".into()),
            ..Settings::default()
        };
        save(d.path(), &s).unwrap();
        assert_eq!(load(d.path()).language.as_deref(), Some("en"));
        let json = fs::read_to_string(d.path().join(FILE_NAME)).unwrap();
        assert!(json.contains("\"language\""));
    }

    #[test]
    fn old_file_without_archive_passwords_loads() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), r#"{"libraryPath":"D:\\x"}"#).unwrap();
        assert!(load(d.path()).archive_passwords.is_empty());
    }

    #[test]
    fn vndb_ero_tags_default_on_and_camel_case() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), r#"{"autostart":false}"#).unwrap();
        assert!(load(d.path()).vndb_ero_tags);
        fs::write(d.path().join(FILE_NAME), r#"{"vndbEroTags":false}"#).unwrap();
        assert!(!load(d.path()).vndb_ero_tags);
        let json = serde_json::to_string(&Settings::default()).unwrap();
        assert!(json.contains(r#""vndbEroTags":true"#), "{json}");
    }

    #[test]
    fn f95_is_off_by_default() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), r#"{"libraryPath":"D:\\x"}"#).unwrap();
        assert!(!load(d.path()).f95_enabled);
    }

    #[test]
    fn round_trip_all_fields() {
        let d = tempdir().unwrap();
        let s = Settings {
            library_path: Some(PathBuf::from(r"D:\Bieb")),
            organizer_target: Some(PathBuf::from(r"D:\Nieuw")),
            auto_delete_archives: true,
            archive_days: 7,
            move_dropped_archives: false,
            autostart: false,
            seven_zip_path: Some(PathBuf::from(r"C:\7z\7z.exe")),
            tray_hint_shown: true,
            language: Some("xx".into()),
            auto_metadata: false,
            f95_enabled: true,
            sources: {
                let mut m = default_sources();
                m.insert("fanza".into(), true);
                m.insert("vndb".into(), false);
                m
            },
            sgdb_api_key: Some("sleutel".into()),
            bangumi_token: Some("token".into()),
            vndb_ero_tags: false,
            archive_passwords: vec!["a b".into(), "ひみつ".into()],
            layout: "ubiquity".into(),
            tile_shape: "square".into(),
            saved_filters: vec![SavedFilter {
                name: "Nieuw".into(),
                query: "status:nieuw".into(),
                icon: "star".into(),
            }],
            mtool_path: Some(r"D:\Tools\MTool".into()),
            locale_emu_path: Some(r"D:\Tools\Locale Emulator".into()),
        };
        save(d.path(), &s).unwrap();
        assert_eq!(load(d.path()), s);
    }

    #[test]
    fn source_defaults_and_partial_maps() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), r#"{"sources":{"vndb":false}}"#).unwrap();
        let s = load(d.path());
        assert!(!s.source_enabled("vndb"));
        for on in ["dlsite", "kimochi", "otomi", "ryuu"] {
            assert!(s.source_enabled(on), "{on}");
        }
        for off in ["egs", "fanza", "bangumi", "sgdb", "f95"] {
            assert!(!s.source_enabled(off), "{off}");
        }
        assert_eq!(s.sources.len(), SOURCE_IDS.len());
        assert!(s.sgdb_api_key.is_none() && s.bangumi_token.is_none());
    }

    #[test]
    fn f95_follows_f95_enabled_and_debug_hides_secrets() {
        let s = Settings {
            f95_enabled: true,
            sgdb_api_key: Some("GEHEIM-1".into()),
            bangumi_token: Some("GEHEIM-2".into()),
            ..Settings::default()
        };
        assert!(s.source_enabled("f95"));
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("GEHEIM"));
    }

    fn sf(name: &str, query: &str, icon: &str) -> SavedFilter {
        SavedFilter {
            name: name.into(),
            query: query.into(),
            icon: icon.into(),
        }
    }

    #[test]
    fn layout_defaults_and_unknown_value() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), "{}").unwrap();
        assert_eq!(load(d.path()).layout, "steam");
        fs::write(d.path().join(FILE_NAME), r#"{"layout":"bogus"}"#).unwrap();
        assert_eq!(load(d.path()).layout, "steam");
        fs::write(d.path().join(FILE_NAME), r#"{"layout":"ubiquity"}"#).unwrap();
        assert_eq!(load(d.path()).layout, "ubiquity");
    }

    #[test]
    fn tile_shape_defaults_portrait() {
        let d = tempdir().unwrap();
        fs::write(d.path().join(FILE_NAME), "{}").unwrap();
        assert_eq!(load(d.path()).tile_shape, "portrait");
        fs::write(d.path().join(FILE_NAME), r#"{"tileShape":"hex"}"#).unwrap();
        assert_eq!(load(d.path()).tile_shape, "portrait");
        fs::write(d.path().join(FILE_NAME), r#"{"tileShape":"square"}"#).unwrap();
        assert_eq!(load(d.path()).tile_shape, "square");
    }

    #[test]
    fn saved_filters_round_trip() {
        let d = tempdir().unwrap();
        let s = Settings {
            saved_filters: vec![
                sf("[Tag] ~ x", "tag:\"a b\" dev:foo", "heart"),
                sf("ひみつ 検索", "ひみつ", "book"),
            ],
            ..Settings::default()
        };
        save(d.path(), &s).unwrap();
        assert_eq!(load(d.path()).saved_filters, s.saved_filters);
    }

    #[test]
    fn load_drops_invalid_filters() {
        let d = tempdir().unwrap();
        let mut list = vec![sf("", "q", "star"), sf("Raket", "q", "rocket")];
        for i in 0..18 {
            list.push(sf(&format!("F{i}"), "q", "star"));
        }
        let s = Settings {
            saved_filters: list,
            ..Settings::default()
        };
        save(d.path(), &s).unwrap();
        let got = load(d.path()).saved_filters;
        assert_eq!(got.len(), 14);
        assert_eq!(got[0].name, "Raket");
        assert_eq!(got[0].icon, "tag");
        assert!(got.iter().all(|f| !f.name.is_empty()));
    }

    #[test]
    fn sanitize_rejects_duplicates_and_long_names() {
        assert!(sanitize_filters(vec![sf("A", "q", "star"), sf(" a ", "q", "star")]).is_err());
        assert!(sanitize_filters(vec![sf(&"x".repeat(41), "q", "star")]).is_err());
        assert!(sanitize_filters(vec![sf("  ", "q", "star")]).is_err());
        assert!(sanitize_filters(vec![sf("A", &"q".repeat(501), "star")]).is_err());
        let many: Vec<_> = (0..15).map(|i| sf(&format!("F{i}"), "q", "star")).collect();
        assert!(sanitize_filters(many).is_err());
        let ok = sanitize_filters(vec![sf("  Naam ", "q", "rocket")]).unwrap();
        assert_eq!(ok, vec![sf("Naam", "q", "tag")]);
    }

    #[test]
    fn parse_layout_and_tile_shape_reject_unknown() {
        assert_eq!(parse_layout("ubiquity"), Some("ubiquity"));
        assert_eq!(parse_layout("steam"), Some("steam"));
        assert_eq!(parse_layout("bogus"), None);
        assert_eq!(parse_layout(""), None);
        assert_eq!(parse_tile_shape("square"), Some("square"));
        assert_eq!(parse_tile_shape("portrait"), Some("portrait"));
        assert_eq!(parse_tile_shape("hex"), None);
    }

    #[test]
    fn load_drops_duplicate_filter_names_case_insensitively() {
        let d = tempdir().unwrap();
        let s = Settings {
            saved_filters: vec![sf("Abc", "1", "star"), sf("aBC", "2", "star")],
            ..Settings::default()
        };
        save(d.path(), &s).unwrap();
        let got = load(d.path()).saved_filters;
        assert_eq!(got, vec![sf("Abc", "1", "star")]);
    }

    #[test]
    fn partial_filter_entries_do_not_break_settings() {
        let d = tempdir().unwrap();
        fs::write(
            d.path().join(FILE_NAME),
            r#"{"libraryPath":"D:\\Bieb","savedFilters":[{"name":"x"},{"query":"tag:a"}]}"#,
        )
        .unwrap();
        let s = load(d.path());
        assert_eq!(s.library_path, Some(PathBuf::from(r"D:\Bieb")));
        assert_eq!(s.saved_filters, vec![sf("x", "", "tag")]);
    }
}
