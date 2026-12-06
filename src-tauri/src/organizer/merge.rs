//! Merge proposal: adding a folder of already-extracted games to the library. Pure: only reads,
//! never writes. Recognition via `import::matching` (same key and version logic
//! as the import); finding game folders via the same scan as the organizer.

use crate::attachments::is_reparse;
use crate::foldernames::{sanitize_component, unique_name};
use crate::fsops::{extended, is_within, same_volume};
use crate::import::matching::{
    ExistingGame, GameMatch, Identity, VersionDecision, decide_version, identify, match_game,
    new_version_folder,
};
use crate::import::unpeel::FoundGame;
use crate::model::Engine;
use crate::naming::title_key;
use crate::organizer::archives::find_archives;
use crate::organizer::plan::PlanProblem;
use crate::scan::walk::find_game_roots_detailed;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MergeKind {
    NewGame,
    /// `game_folder` = folder name under `common` of the existing game.
    NewVersion {
        game_folder: String,
    },
    AlreadyPresent {
        game_folder: String,
    },
    /// Several existing games match; the user chooses (overrides `game_folder`).
    Ambiguous {
        candidates: Vec<String>,
    },
    NotGame,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeItem {
    /// Source folder (the unit that is moved or copied); key for the overrides.
    pub source: PathBuf,
    pub title: String,
    pub version: Option<String>,
    pub kind: MergeKind,
    /// `<library>\common\<game>\<version folder>`; only for `NewGame` and `NewVersion`.
    pub target: Option<PathBuf>,
    pub include: bool,
    /// Game root inside `source` (for execution; not sent to the UI).
    #[serde(skip)]
    pub root: PathBuf,
    #[serde(skip)]
    pub engine: Engine,
    #[serde(skip)]
    pub label: Option<String>,
    /// Name of the source folder, becomes `originalName` in `game.json`.
    #[serde(skip)]
    pub original_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergePlan {
    pub id: String,
    pub source: PathBuf,
    pub target: PathBuf,
    /// Different drive than the library: copy (originals stay); otherwise move.
    pub copy: bool,
    /// Links (junctions/symlinks) in the source that were skipped ("link overgeslagen"); does not block.
    pub skipped_links: Vec<PathBuf>,
    pub items: Vec<MergeItem>,
    pub problems: Vec<PlanProblem>,
}

impl MergePlan {
    pub fn blocked(&self) -> bool {
        !self.problems.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MergeItemOverride {
    pub title: Option<String>,
    /// Folder name under `common` of an existing game (resolves "Ambiguous" or sends a folder
    /// to another game).
    pub game_folder: Option<String>,
    pub include: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MergeOverrides {
    /// Key = `MergeItem.source`.
    pub items: HashMap<PathBuf, MergeItemOverride>,
}

pub fn plan_merge(
    source: &Path,
    library: &Path,
    existing: &[ExistingGame],
    overrides: &MergeOverrides,
) -> MergePlan {
    plan_merge_with(source, library, existing, overrides, &same_volume)
}

fn names_lower(dir: &Path) -> HashSet<String> {
    fs::read_dir(extended(dir))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

/// What was dragged, for the choice between "Map toevoegen" and the import (read-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DropKind {
    /// Every path is a folder with extracted games (game roots found).
    UnpackedGames,
    /// No path is a folder with extracted games: files/archives, or folders without games.
    Archives,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DropClass {
    pub kind: DropKind,
}

/// Classifies dragged paths with the same game-root detection as the merge proposal.
/// An archive somewhere inside an extracted game folder therefore does not count as an import.
pub fn classify_dropped(paths: &[PathBuf]) -> DropClass {
    let has_games = |p: &PathBuf| {
        fs::metadata(extended(p)).is_ok_and(|m| m.is_dir())
            && find_game_roots_detailed(p).is_ok_and(|w| !w.roots.is_empty())
    };
    let n = paths.iter().filter(|p| has_games(p)).count();
    let kind = if paths.is_empty() || n == 0 {
        DropKind::Archives
    } else if n == paths.len() {
        DropKind::UnpackedGames
    } else {
        DropKind::Mixed
    };
    DropClass { kind }
}

/// Is there a merge run that is not finished (not yet ended, or an undo that is not
/// finished), or did an interrupted copy leave a `.pgl-copy` in a game folder without `game.json`?
/// Then no new proposal may be made: resume or undo first.
pub(crate) fn unfinished_run(library: &Path) -> bool {
    use crate::journal::{RunStatus, journal_dir, list_runs};
    if list_runs(&journal_dir(library)).is_ok_and(|runs| {
        runs.iter().any(|r| {
            !r.unreadable
                && r.source == r.target
                && matches!(
                    r.status(),
                    RunStatus::Incomplete | RunStatus::UndoIncomplete
                )
        })
    }) {
        return true;
    }
    let Ok(rd) = fs::read_dir(extended(&library.join("common"))) else {
        return false;
    };
    rd.flatten().any(|g| {
        let dir = g.path();
        let has_staging = fs::read_dir(extended(&dir)).is_ok_and(|inner| {
            inner.flatten().any(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with('.') && n.ends_with(".pgl-copy")
            })
        });
        has_staging && !dir.join(crate::manifest::MANIFEST_FILE).exists()
    })
}

/// Like `plan_merge`, with an injectable volume check (for tests).
pub fn plan_merge_with(
    source: &Path,
    library: &Path,
    existing: &[ExistingGame],
    overrides: &MergeOverrides,
    volume_same: &dyn Fn(&Path, &Path) -> io::Result<bool>,
) -> MergePlan {
    let mut plan = MergePlan {
        id: uuid::Uuid::new_v4().to_string(),
        source: source.to_path_buf(),
        target: library.to_path_buf(),
        copy: false,
        skipped_links: Vec::new(),
        items: Vec::new(),
        problems: Vec::new(),
    };
    // A source that is itself a link is rejected; otherwise we compare the real paths.
    if fs::symlink_metadata(extended(source)).is_ok_and(|m| is_reparse(&m)) {
        plan.problems.push(PlanProblem::Unreadable(format!(
            "{}: link",
            source.display()
        )));
        return plan;
    }
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (rs, rl) = (real(source), real(library));
    let (s_in_t, t_in_s) = (
        is_within(source, library) || is_within(&rs, &rl),
        is_within(library, source) || is_within(&rl, &rs),
    );
    if s_in_t && t_in_s {
        plan.problems.push(PlanProblem::SameFolder);
    } else if t_in_s {
        plan.problems.push(PlanProblem::TargetInsideSource);
    } else if s_in_t {
        plan.problems.push(PlanProblem::SourceInsideTarget);
    }
    if !plan.problems.is_empty() {
        return plan;
    }
    match volume_same(source, library) {
        Ok(same) => plan.copy = !same,
        Err(e) => {
            plan.copy = true;
            plan.problems
                .push(PlanProblem::Unreadable(format!("volume: {e}")));
        }
    }
    if let Ok(text) = fs::read_to_string(library.join(".launcher").join("lock")) {
        let holder = text.trim();
        if !holder.is_empty() && holder != crate::commands::host_name() {
            plan.problems
                .push(PlanProblem::TargetLocked(holder.to_string()));
        }
    }

    if unfinished_run(library) {
        plan.problems.push(PlanProblem::UnfinishedRun);
    }

    let walk = match find_game_roots_detailed(source) {
        Ok(w) => w,
        Err(e) => {
            plan.problems.push(PlanProblem::Unreadable(format!(
                "{}: {e}",
                source.display()
            )));
            return plan;
        }
    };
    for p in &walk.unreadable {
        plan.problems
            .push(PlanProblem::Unreadable(p.display().to_string()));
    }
    let is_link = |p: &Path| fs::symlink_metadata(extended(p)).is_ok_and(|m| is_reparse(&m));
    let mut skipped: Vec<PathBuf> = Vec::new();
    let mut units: Vec<_> = Vec::new();
    for r in &walk.roots {
        // The unit or a folder between source and root is a link: skip, do not block.
        let mut link = None;
        let mut cur = Some(r.path.as_path());
        while let Some(c) = cur {
            if c == source || !c.starts_with(source) {
                break;
            }
            if is_link(c) {
                link = Some(c.to_path_buf());
            }
            cur = c.parent();
        }
        match link {
            Some(l) => skipped.push(l),
            None => units.push(r.clone()),
        }
    }
    units.sort_by(|a, b| a.unit.cmp(&b.unit));
    units.dedup_by(|a, b| a.unit == b.unit);
    let unit_paths: Vec<PathBuf> = units.iter().map(|u| u.unit.clone()).collect();

    if units.is_empty() {
        skipped.sort();
        skipped.dedup();
        plan.skipped_links = skipped;
        if !find_archives(source, &unit_paths).is_empty() {
            plan.problems.push(PlanProblem::OnlyArchives);
        } else if plan.skipped_links.is_empty() {
            plan.problems.push(PlanProblem::NoGames);
        }
        return plan;
    }

    let common = library.join("common");
    // Folder names under `common` that are taken, including new games from this proposal.
    let mut taken_common = names_lower(&common);
    // Per new game (key): (folder name, taken version folder names).
    let mut new_games: HashMap<String, (String, HashSet<String>)> = HashMap::new();
    // Per existing game (index): taken version folder names (disk plus this proposal).
    let mut ex_taken: HashMap<usize, HashSet<String>> = HashMap::new();

    for u in &units {
        let ov = overrides.items.get(&u.unit);
        let found = FoundGame {
            unit: u.unit.clone(),
            root: u.path.clone(),
            engine: u.engine,
            name_source: u.name_source.clone(),
        };
        let mut id: Identity = identify(&u.name_source, &found, false);
        if title_key(&id.title).is_empty() {
            id.title = u.name_source.clone();
        }
        if let Some(t) = ov
            .and_then(|o| o.title.as_deref())
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            id.title = t.to_string();
        }
        let forced = ov
            .and_then(|o| o.game_folder.as_deref())
            .and_then(|f| {
                existing
                    .iter()
                    .position(|g| g.folder_name.eq_ignore_ascii_case(f))
            })
            .map(GameMatch::Existing);
        let matched = forced.unwrap_or_else(|| match_game(&id, existing, &[]));

        let (kind, title, target, default_include) = match matched {
            GameMatch::Existing(i) => {
                let g = &existing[i];
                let folder = g.folder_name.clone();
                match decide_version(&id, g, &u.unit) {
                    VersionDecision::SameVersion { .. } => (
                        MergeKind::AlreadyPresent {
                            game_folder: folder,
                        },
                        g.manifest.title.clone(),
                        None,
                        false,
                    ),
                    VersionDecision::NewVersion { folder: v }
                    | VersionDecision::UnknownVersion { folder: v } => {
                        let taken = ex_taken.entry(i).or_insert_with(|| {
                            let mut t = names_lower(&g.dir);
                            t.extend(g.manifest.versions.iter().map(|v| v.folder.to_lowercase()));
                            t
                        });
                        let (v, _) = unique_name(&v, taken);
                        (
                            MergeKind::NewVersion {
                                game_folder: folder,
                            },
                            g.manifest.title.clone(),
                            Some(common.join(&g.folder_name).join(v)),
                            true,
                        )
                    }
                }
            }
            GameMatch::Ambiguous(candidates) => (
                MergeKind::Ambiguous { candidates },
                id.title.clone(),
                None,
                false,
            ),
            // `match_game` gets no load problems from this (those show up as Unreadable in the
            // proposal); this branch is for the case that this changes later: block the folder.
            GameMatch::CorruptManifest(dir) => (
                MergeKind::Ambiguous {
                    candidates: vec![dir],
                },
                id.title.clone(),
                None,
                false,
            ),
            GameMatch::New => {
                let key = match title_key(&id.title) {
                    k if k.is_empty() => u.name_source.to_lowercase(),
                    k => k,
                };
                let (dir, taken) = new_games.entry(key).or_insert_with(|| {
                    let name = unique_name(&sanitize_component(&id.title), &mut taken_common).0;
                    (name, HashSet::new())
                });
                let (v, _) = new_version_folder(&id, taken);
                (
                    MergeKind::NewGame,
                    id.title.clone(),
                    Some(common.join(&*dir).join(v)),
                    true,
                )
            }
        };
        let includable = matches!(kind, MergeKind::NewGame | MergeKind::NewVersion { .. });
        let include = includable && ov.and_then(|o| o.include).unwrap_or(default_include);
        plan.items.push(MergeItem {
            source: u.unit.clone(),
            title,
            version: id.version.clone(),
            kind,
            target,
            include,
            root: u.path.clone(),
            engine: u.engine,
            label: id.label.clone(),
            original_name: u.name_source.clone(),
        });
    }

    // Non-games: folders in the source or in batch folders that are not a game.
    let unit_set: HashSet<&PathBuf> = unit_paths.iter().collect();
    let mut batches: HashSet<PathBuf> = HashSet::new();
    for u in &unit_paths {
        let mut cur = u.parent();
        while let Some(a) = cur {
            if a == source || !a.starts_with(source) {
                break;
            }
            batches.insert(a.to_path_buf());
            cur = a.parent();
        }
    }
    let mut containers: Vec<PathBuf> = batches.iter().cloned().collect();
    containers.push(source.to_path_buf());
    containers.sort();
    for c in containers {
        let rd = match fs::read_dir(extended(&c)) {
            Ok(rd) => rd,
            Err(e) => {
                plan.problems
                    .push(PlanProblem::Unreadable(format!("{}: {e}", c.display())));
                continue;
            }
        };
        let mut dirs: Vec<PathBuf> = Vec::new();
        for e in rd {
            match e {
                Ok(e) => {
                    let path = c.join(e.file_name());
                    if is_link(&path) {
                        skipped.push(path);
                    } else if e.file_type().is_ok_and(|t| t.is_dir()) {
                        dirs.push(path);
                    }
                }
                Err(err) => plan
                    .problems
                    .push(PlanProblem::Unreadable(format!("{}: {err}", c.display()))),
            }
        }
        dirs.sort();
        for path in dirs {
            if unit_set.contains(&path) || batches.contains(&path) {
                continue;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            plan.items.push(MergeItem {
                source: path.clone(),
                title: name.clone(),
                version: None,
                kind: MergeKind::NotGame,
                target: None,
                include: false,
                root: path,
                engine: Engine::Unknown,
                label: None,
                original_name: name,
            });
        }
    }
    skipped.sort();
    skipped.dedup();
    plan.skipped_links = skipped;
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::write_atomic;
    use crate::import::matching::load_existing;
    use crate::manifest::{GameManifest, MANIFEST_FILE, MANIFEST_SCHEMA, ManifestVersion, to_json};
    use crate::test_support::make_tree;
    use tempfile::tempdir;

    fn ver(folder: &str, version: Option<&str>) -> ManifestVersion {
        ManifestVersion {
            folder: folder.into(),
            version: version.map(Into::into),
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
        }
    }

    fn put_game(lib: &Path, dir: &str, title: &str, versions: &[(&str, Option<&str>)]) {
        let d = lib.join("common").join(dir);
        for (f, _) in versions {
            make_tree(&d.join(f), &["Game.exe"]);
        }
        let m = GameManifest {
            schema: MANIFEST_SCHEMA,
            id: format!("id-{dir}"),
            title: title.into(),
            versions: versions.iter().map(|(f, v)| ver(f, *v)).collect(),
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

    fn plan_with(source: &Path, lib: &Path, ov: &MergeOverrides, same: bool) -> MergePlan {
        let (existing, _) = load_existing(&lib.join("common")).unwrap();
        plan_merge_with(source, lib, &existing, ov, &|_, _| Ok(same))
    }

    fn item<'a>(plan: &'a MergePlan, name: &str) -> &'a MergeItem {
        plan.items
            .iter()
            .find(|i| i.source.file_name().unwrap().to_string_lossy() == name)
            .unwrap_or_else(|| panic!("geen item {name}: {:#?}", plan.items))
    }

    #[test]
    fn new_game_and_new_version_and_present() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        put_game(&lib, "Alpha", "Alpha", &[("1.0", Some("1.0"))]);
        make_tree(
            &src,
            &[
                "Alpha v1.0/Alpha.exe",
                "Alpha v2.0/Alpha.exe",
                "Beta v0.5/Beta.exe",
                "Notes/readme.txt",
            ],
        );
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert!(!plan.copy);
        let present = item(&plan, "Alpha v1.0");
        assert_eq!(
            present.kind,
            MergeKind::AlreadyPresent {
                game_folder: "Alpha".into()
            }
        );
        assert!(!present.include && present.target.is_none());
        let newer = item(&plan, "Alpha v2.0");
        assert_eq!(
            newer.kind,
            MergeKind::NewVersion {
                game_folder: "Alpha".into()
            }
        );
        assert!(newer.include);
        assert_eq!(
            newer.target.as_deref(),
            Some(lib.join("common").join("Alpha").join("2.0").as_path())
        );
        let beta = item(&plan, "Beta v0.5");
        assert_eq!(beta.kind, MergeKind::NewGame);
        assert!(beta.include);
        assert_eq!(
            beta.target.as_deref(),
            Some(lib.join("common").join("Beta").join("0.5").as_path())
        );
        let notes = item(&plan, "Notes");
        assert_eq!(notes.kind, MergeKind::NotGame);
        assert!(!notes.include);
        // The proposal writes nothing.
        assert!(!lib.join("common").join("Beta").exists());
    }

    #[test]
    fn same_game_twice_one_present_one_new() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        put_game(&lib, "Alpha", "Alpha", &[("1.0", Some("1.0"))]);
        make_tree(&src, &["Alpha v1.0/Alpha.exe", "Alpha v1.1/Alpha.exe"]);
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        assert!(matches!(
            item(&plan, "Alpha v1.0").kind,
            MergeKind::AlreadyPresent { .. }
        ));
        assert!(matches!(
            item(&plan, "Alpha v1.1").kind,
            MergeKind::NewVersion { .. }
        ));
        let games: HashSet<_> = plan
            .items
            .iter()
            .filter_map(|i| i.target.as_ref()?.parent().map(Path::to_path_buf))
            .collect();
        assert_eq!(games.len(), 1);
    }

    #[test]
    fn same_new_game_and_version_twice_gets_unique_folders() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(
            &src,
            &[
                "one/Gamma v1.0/Gamma.exe",
                "one/Zeta v1/Zeta.exe",
                "two/Gamma v1.0/Gamma.exe",
                "two/Eta v1/Eta.exe",
            ],
        );
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        let targets: Vec<_> = plan
            .items
            .iter()
            .filter(|i| i.kind == MergeKind::NewGame && i.title == "Gamma")
            .map(|i| i.target.clone().unwrap())
            .collect();
        assert_eq!(targets.len(), 2, "{:#?}", plan.items);
        assert_ne!(targets[0], targets[1]);
        assert_eq!(targets[0].parent(), targets[1].parent());
    }

    #[test]
    fn ambiguous_requires_choice() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        put_game(&lib, "Delta", "Delta", &[("1.0", Some("1.0"))]);
        put_game(&lib, "Delta Copy", "Delta", &[("1.0", Some("1.0"))]);
        make_tree(&src, &["Delta v2.0/Delta.exe"]);
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        let it = item(&plan, "Delta v2.0");
        assert!(matches!(&it.kind, MergeKind::Ambiguous { candidates } if candidates.len() == 2));
        assert!(!it.include && it.target.is_none());

        let mut ov = MergeOverrides::default();
        ov.items.insert(
            it.source.clone(),
            MergeItemOverride {
                game_folder: Some("Delta Copy".into()),
                include: Some(true),
                ..Default::default()
            },
        );
        let plan = plan_with(&src, &lib, &ov, true);
        let it = item(&plan, "Delta v2.0");
        assert_eq!(
            it.kind,
            MergeKind::NewVersion {
                game_folder: "Delta Copy".into()
            }
        );
        assert!(it.include);
        assert!(
            it.target
                .as_ref()
                .unwrap()
                .starts_with(lib.join("common").join("Delta Copy"))
        );
    }

    #[test]
    fn overrides_title_and_include() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(&src, &["Beta v0.5/Beta.exe"]);
        let mut ov = MergeOverrides::default();
        ov.items.insert(
            src.join("Beta v0.5"),
            MergeItemOverride {
                title: Some("Betamax".into()),
                include: Some(false),
                ..Default::default()
            },
        );
        let plan = plan_with(&src, &lib, &ov, true);
        let it = item(&plan, "Beta v0.5");
        assert_eq!(it.title, "Betamax");
        assert!(!it.include);
        assert!(
            it.target
                .as_ref()
                .unwrap()
                .starts_with(lib.join("common").join("Betamax"))
        );
    }

    #[test]
    fn copy_mode_when_other_volume() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(&src, &["Beta v0.5/Beta.exe"]);
        assert!(plan_with(&src, &lib, &MergeOverrides::default(), false).copy);
        assert!(!plan_with(&src, &lib, &MergeOverrides::default(), true).copy);
    }

    #[test]
    fn source_inside_library_refused() {
        let t = tempdir().unwrap();
        let lib = t.path().join("lib");
        let inside = lib.join("inbox").join("batch");
        make_tree(&inside, &["Beta v0.5/Beta.exe"]);
        let plan = plan_with(&inside, &lib, &MergeOverrides::default(), true);
        assert_eq!(plan.problems, vec![PlanProblem::SourceInsideTarget]);
        assert!(plan.items.is_empty());
        let plan = plan_with(&lib, &inside, &MergeOverrides::default(), true);
        assert_eq!(plan.problems, vec![PlanProblem::TargetInsideSource]);
        let plan = plan_with(&lib, &lib, &MergeOverrides::default(), true);
        assert_eq!(plan.problems, vec![PlanProblem::SameFolder]);
    }

    #[test]
    fn archives_only_folder_points_to_import() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(&lib, &[]);
        make_tree(&src, &["Alpha v1.0.zip", "Beta v2.rar"]);
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        assert_eq!(plan.problems, vec![PlanProblem::OnlyArchives]);
        assert!(plan.items.is_empty());
    }

    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn junctions_in_source_are_skipped_without_blocking() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        put_game(&lib, "Alpha", "Alpha", &[("1.0", Some("1.0"))]);
        make_tree(&src, &["Beta v0.5/Beta.exe", "Other v1/Other.exe"]);
        let outside = t.path().join("elsewhere");
        make_tree(&outside, &["Gamma v1/Gamma.exe"]);
        assert!(junction(&src.join("Gamma v1"), &outside.join("Gamma v1")));
        assert!(junction(
            &src.join("Alpha v9"),
            &lib.join("common").join("Alpha").join("1.0")
        ));
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert_eq!(plan.skipped_links.len(), 2, "{:#?}", plan.skipped_links);
        let names: Vec<_> = plan.items.iter().map(|i| i.title.clone()).collect();
        assert!(
            !names.iter().any(|n| n == "Gamma" || n == "Alpha"),
            "{names:?}"
        );
        assert_eq!(plan.items.len(), 2);

        // A source that is itself a junction to the library is rejected.
        let jsrc = t.path().join("jsrc");
        assert!(junction(&jsrc, &lib));
        let plan = plan_with(&jsrc, &lib, &MergeOverrides::default(), true);
        assert!(plan.blocked());
        assert!(plan.items.is_empty());
    }

    #[test]
    fn empty_source_reports_no_games() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(&src, &["readme.txt"]);
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        assert_eq!(plan.problems, vec![PlanProblem::NoGames]);
    }

    #[test]
    fn empty_title_key_does_not_merge_sources() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(&src, &["[1]/A.exe", "[2]/B.exe"]);
        let plan = plan_with(&src, &lib, &MergeOverrides::default(), true);
        let games: HashSet<_> = plan
            .items
            .iter()
            .filter(|i| i.kind == MergeKind::NewGame)
            .map(|i| i.target.clone().unwrap().parent().unwrap().to_path_buf())
            .collect();
        assert_eq!(games.len(), 2, "{:#?}", plan.items);
    }

    #[test]
    fn volume_error_is_a_problem_and_copies() {
        let t = tempdir().unwrap();
        let (lib, src) = (t.path().join("lib"), t.path().join("src"));
        make_tree(&src, &["Beta v0.5/Beta.exe"]);
        let plan = plan_merge_with(&src, &lib, &[], &MergeOverrides::default(), &|_, _| {
            Err(io::Error::other("kapot"))
        });
        assert!(plan.copy);
        assert!(matches!(plan.problems[..], [PlanProblem::Unreadable(_)]));
    }
}
