//! Linking a found game to the library and the version decision.

use crate::foldernames::{sanitize_component, unique_name, version_folder_name};
use crate::fsops::extended;
use crate::import::unpeel::FoundGame;
use crate::manifest::{GameManifest, read_manifest};
use crate::model::ParsedName;
use crate::naming::{compare_versions, parse_name, title_key};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ExistingGame {
    pub dir: PathBuf,
    pub folder_name: String,
    pub manifest: GameManifest,
    /// Title plus titles of all `originalName`s (as `title_key`).
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadProblem {
    pub dir: PathBuf,
    /// `title_key(folder name)`
    pub key: String,
    pub error: String,
}

/// Reads all game folders under `common`; a broken `game.json` becomes a `LoadProblem`.
pub fn load_existing(common: &Path) -> io::Result<(Vec<ExistingGame>, Vec<LoadProblem>)> {
    let mut games = Vec::new();
    let mut problems = Vec::new();
    let rd = match fs::read_dir(extended(common)) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((games, problems)),
        Err(e) => return Err(e),
    };
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    for e in rd {
        let e = e?;
        if e.file_type()?.is_dir() {
            dirs.push((e.file_name().to_string_lossy().into_owned(), e.path()));
        }
    }
    dirs.sort_by_key(|(n, _)| n.to_lowercase());
    for (name, dir) in dirs {
        match read_manifest(&dir) {
            Ok(None) => {}
            Ok(Some(manifest)) => {
                let mut keys = vec![title_key(&manifest.title)];
                for v in &manifest.versions {
                    if let Some(o) = &v.original_name {
                        keys.push(title_key(&parse_name(o).title));
                    }
                }
                keys.retain(|k| !k.is_empty());
                keys.dedup();
                games.push(ExistingGame {
                    dir,
                    folder_name: name,
                    manifest,
                    keys,
                });
            }
            Err(e) => problems.push(LoadProblem {
                key: title_key(&name),
                dir,
                error: e.to_string(),
            }),
        }
    }
    Ok((games, problems))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub title: String,
    pub version: Option<String>,
    pub label: Option<String>,
    pub original: String,
}

/// Archive name first (1 game), unit name first (≥ 2 games); fill in missing parts from the other source.
pub fn identify(archive_stem: &str, game: &FoundGame, single: bool) -> Identity {
    let from_archive = parse_name(archive_stem);
    let from_unit = parse_name(&game.name_source);
    let (first, second, original) = if single {
        (from_archive, from_unit, archive_stem.to_string())
    } else {
        (from_unit, from_archive, game.name_source.clone())
    };
    let title = if title_key(&first.title).is_empty() {
        second.title.clone()
    } else {
        first.title.clone()
    };
    Identity {
        title,
        version: first.version.or(second.version),
        label: first.label.or(second.label),
        original,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GameMatch {
    New,
    Existing(usize),
    Ambiguous(Vec<String>),
    CorruptManifest(String),
}

pub fn match_game(id: &Identity, existing: &[ExistingGame], problems: &[LoadProblem]) -> GameMatch {
    let k = title_key(&id.title);
    if k.is_empty() {
        return GameMatch::New;
    }
    let hits: Vec<usize> = existing
        .iter()
        .enumerate()
        .filter(|(_, g)| g.keys.contains(&k))
        .map(|(i, _)| i)
        .collect();
    match hits.len() {
        0 => match problems.iter().find(|p| p.key == k) {
            Some(p) => GameMatch::CorruptManifest(
                p.dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            None => GameMatch::New,
        },
        1 => GameMatch::Existing(hits[0]),
        _ => GameMatch::Ambiguous(
            hits.iter()
                .map(|&i| existing[i].folder_name.clone())
                .collect(),
        ),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum VersionDecision {
    NewVersion { folder: String },
    SameVersion { folder: String },
    UnknownVersion { folder: String },
}

fn taken_folders(game: &ExistingGame) -> HashSet<String> {
    let mut taken: HashSet<String> = game
        .manifest
        .versions
        .iter()
        .map(|v| v.folder.to_lowercase())
        .collect();
    if let Ok(rd) = fs::read_dir(extended(&game.dir)) {
        taken.extend(
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase()),
        );
    }
    taken
}

pub fn decide_version(id: &Identity, game: &ExistingGame, staging_unit: &Path) -> VersionDecision {
    let mut taken = taken_folders(game);
    let versions = &game.manifest.versions;
    match &id.version {
        Some(new) => {
            let same = versions.iter().find(|v| {
                v.label == id.label
                    && v.version
                        .as_deref()
                        .is_some_and(|ev| compare_versions(ev, new) == Ordering::Equal)
            });
            match same {
                Some(v) => VersionDecision::SameVersion {
                    folder: v.folder.clone(),
                },
                None => VersionDecision::NewVersion {
                    folder: new_version_folder(id, &mut taken).0,
                },
            }
        }
        None => {
            let unknown: Vec<_> = versions.iter().filter(|v| v.version.is_none()).collect();
            if unknown.is_empty() {
                return VersionDecision::NewVersion {
                    folder: new_version_folder(id, &mut taken).0,
                };
            }
            let sig = content_signature(staging_unit);
            match unknown
                .iter()
                .find(|v| content_signature(&game.dir.join(&v.folder)) == sig)
            {
                Some(v) => VersionDecision::SameVersion {
                    folder: v.folder.clone(),
                },
                None => VersionDecision::UnknownVersion {
                    folder: new_version_folder(id, &mut taken).0,
                },
            }
        }
    }
}

/// (file count, total bytes), recursive, symlinks not followed.
pub fn content_signature(dir: &Path) -> (u64, u64) {
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(extended(&d)) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                files += 1;
                bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (files, bytes)
}

pub fn new_version_folder(id: &Identity, taken: &mut HashSet<String>) -> (String, bool) {
    let parsed = ParsedName {
        title: id.title.clone(),
        version: id.version.clone(),
        label: id.label.clone(),
    };
    unique_name(&version_folder_name(&parsed, &id.original), taken)
}

pub fn new_game_folder(title: &str, common: &Path) -> io::Result<String> {
    let mut taken = HashSet::new();
    match fs::read_dir(extended(common)) {
        Ok(rd) => {
            for e in rd {
                taken.insert(e?.file_name().to_string_lossy().to_lowercase());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(unique_name(&sanitize_component(title), &mut taken).0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::write_atomic;
    use crate::manifest::{GameManifest, MANIFEST_FILE, MANIFEST_SCHEMA, ManifestVersion, to_json};
    use crate::model::Engine;
    use std::fs;
    use tempfile::tempdir;

    fn ver(folder: &str, version: Option<&str>, original: Option<&str>) -> ManifestVersion {
        ManifestVersion {
            folder: folder.into(),
            version: version.map(Into::into),
            label: None,
            engine: Engine::RenPy,
            launch: None,
            user_override: false,
            added_at: 1,
            size_bytes: None,
            last_played: None,
            original_name: original.map(Into::into),
            source_archive: None,
            file_count: None,
            playtime_secs: 0,
            extra: Default::default(),
        }
    }

    fn put_game(common: &Path, dir: &str, title: &str, versions: Vec<ManifestVersion>) {
        let d = common.join(dir);
        fs::create_dir_all(&d).unwrap();
        let m = GameManifest {
            schema: MANIFEST_SCHEMA,
            id: format!("id-{dir}"),
            title: title.into(),
            versions,
            default_version: None,
            save_dir_override: None,
            sources: vec![],
            tags: vec![],
            description: None,
            developer: None,
            last_played: None,
            playtime_secs: 0,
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
        };
        write_atomic(&d.join(MANIFEST_FILE), &to_json(&m)).unwrap();
    }

    fn found(unit: &str) -> FoundGame {
        FoundGame {
            unit: PathBuf::from(unit),
            root: PathBuf::from(unit),
            engine: Engine::RenPy,
            name_source: unit.into(),
        }
    }

    fn id(stem: &str, unit: &str) -> Identity {
        identify(stem, &found(unit), true)
    }

    #[test]
    fn identify_from_archive() {
        let i = id("Gladiator Who Fucks v0.9", "Gladiator_Who_Fucks-0.9-pc");
        assert_eq!(i.title, "Gladiator Who Fucks");
        assert_eq!(i.version.as_deref(), Some("0.9"));
        let i = id("TameIt2-prod-PC-0.13.0.239", "TameIt2");
        assert_eq!(i.title, "TameIt2");
        assert_eq!(i.version.as_deref(), Some("0.13.0.239"));
        let i = id("Mamatomo", "Mamatomo_v1.2");
        assert_eq!(i.title, "Mamatomo");
        assert_eq!(i.version.as_deref(), Some("1.2"));
        let i = identify("Pack", &found("GameB v2"), false);
        assert_eq!(i.title, "GameB");
        assert_eq!(i.version.as_deref(), Some("2"));
    }

    #[test]
    fn match_existing_by_title() {
        let t = tempdir().unwrap();
        put_game(
            t.path(),
            "Gladiator Who Fucks",
            "Gladiator Who Fucks",
            vec![],
        );
        put_game(t.path(), "TameIt2", "TameIt2", vec![]);
        let (ex, pr) = load_existing(t.path()).unwrap();
        assert!(pr.is_empty());
        let i = id("Gladiator Who Fucks v0.9", "x");
        match match_game(&i, &ex, &pr) {
            GameMatch::Existing(n) => assert_eq!(ex[n].folder_name, "Gladiator Who Fucks"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            match_game(&id("Nieuwe Game v1", "x"), &ex, &pr),
            GameMatch::New
        );
    }

    #[test]
    fn match_by_original_name() {
        let t = tempdir().unwrap();
        put_game(
            t.path(),
            "Shameless Gensokyo Room",
            "Shameless Gensokyo Room",
            vec![ver("1.07", Some("1.07"), Some("ShamelessGensokyoRoom"))],
        );
        let (ex, pr) = load_existing(t.path()).unwrap();
        let i = id("ShamelessGensokyoRoom_v1.08", "x");
        assert_eq!(match_game(&i, &ex, &pr), GameMatch::Existing(0));
    }

    #[test]
    fn match_ambiguous() {
        let t = tempdir().unwrap();
        put_game(t.path(), "Foo", "Foo", vec![]);
        put_game(t.path(), "Foo (2)", "Foo", vec![]);
        let (ex, pr) = load_existing(t.path()).unwrap();
        assert_eq!(
            match_game(&id("Foo v1", "x"), &ex, &pr),
            GameMatch::Ambiguous(vec!["Foo".into(), "Foo (2)".into()])
        );
    }

    #[test]
    fn corrupt_manifest_is_attention() {
        let t = tempdir().unwrap();
        let bar = t.path().join("Bar");
        fs::create_dir_all(&bar).unwrap();
        fs::write(bar.join("game.json"), "{kapot").unwrap();
        let (ex, pr) = load_existing(t.path()).unwrap();
        assert!(ex.is_empty());
        assert_eq!(pr.len(), 1);
        assert_eq!(pr[0].key, "bar");
        assert_eq!(
            match_game(&id("Bar v2", "x"), &ex, &pr),
            GameMatch::CorruptManifest("Bar".into())
        );
        assert_eq!(fs::read(bar.join("game.json")).unwrap(), b"{kapot");
    }

    #[test]
    fn match_gladiator_unknown_existing_version() {
        let t = tempdir().unwrap();
        put_game(
            t.path(),
            "Gladiator Who Fucks",
            "Gladiator Who Fucks",
            vec![ver("Gladiator_Who_Fucks-pc", None, None)],
        );
        let (ex, _) = load_existing(t.path()).unwrap();
        let i = id("Gladiator Who Fucks v0.9", "x");
        let stg = t.path().join("stg");
        fs::create_dir_all(&stg).unwrap();
        assert_eq!(
            decide_version(&i, &ex[0], &stg),
            VersionDecision::NewVersion {
                folder: "0.9".into()
            }
        );
    }

    #[test]
    fn match_same_version() {
        let t = tempdir().unwrap();
        put_game(
            t.path(),
            "TameIt2",
            "TameIt2",
            vec![ver("0.13.0.239", Some("0.13.0.239"), None)],
        );
        let (ex, _) = load_existing(t.path()).unwrap();
        let stg = t.path().join("stg");
        fs::create_dir_all(&stg).unwrap();
        assert_eq!(
            decide_version(&id("TameIt2-prod-PC-0.13.0.239", "x"), &ex[0], &stg),
            VersionDecision::SameVersion {
                folder: "0.13.0.239".into()
            }
        );
        assert_eq!(
            decide_version(&id("TameIt2-prod-PC-0.13.0.240", "x"), &ex[0], &stg),
            VersionDecision::NewVersion {
                folder: "0.13.0.240".into()
            }
        );
    }

    #[test]
    fn match_both_unknown() {
        let t = tempdir().unwrap();
        put_game(
            t.path(),
            "Mamatomo",
            "Mamatomo",
            vec![ver("Mamatomo", None, None)],
        );
        let old = t.path().join("Mamatomo").join("Mamatomo");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("a.txt"), b"1234").unwrap();
        fs::write(old.join("b.txt"), b"5678").unwrap();
        let (ex, _) = load_existing(t.path()).unwrap();
        let same = t.path().join("same");
        fs::create_dir_all(&same).unwrap();
        fs::write(same.join("a.txt"), b"abcd").unwrap();
        fs::write(same.join("b.txt"), b"efgh").unwrap();
        let i = id("Mamatomo", "Mamatomo");
        assert_eq!(i.version, None);
        assert_eq!(
            decide_version(&i, &ex[0], &same),
            VersionDecision::SameVersion {
                folder: "Mamatomo".into()
            }
        );
        let diff = t.path().join("diff");
        fs::create_dir_all(&diff).unwrap();
        for n in ["a", "b", "c"] {
            fs::write(diff.join(n), b"x").unwrap();
        }
        match decide_version(&i, &ex[0], &diff) {
            VersionDecision::UnknownVersion { folder } => {
                assert_eq!(folder, "Mamatomo (2)");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(content_signature(&old), (2, 8));
    }

    #[test]
    fn new_game_folder_sanitized() {
        let t = tempdir().unwrap();
        assert_eq!(new_game_folder("CON", t.path()).unwrap(), "CON_");
        fs::create_dir_all(t.path().join("Foo")).unwrap();
        assert_eq!(new_game_folder("foo", t.path()).unwrap(), "foo (2)");
    }
}
