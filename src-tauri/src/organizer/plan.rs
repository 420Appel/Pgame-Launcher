//! Reorganization proposal (from -> to). Pure: only reads, never writes.

use crate::foldernames::{sanitize_component, unique_name, version_folder_name};
use crate::fsops::{is_within, same_volume};
use crate::journal::Action;
use crate::manifest::{
    GameManifest, MANIFEST_FILE, MANIFEST_SCHEMA, ManifestVersion, PriorIndex, launch_to_manifest,
    new_game_id, read_manifest, to_json,
};
use crate::model::{Engine, LaunchTarget};
use crate::naming::{compare_versions, parse_name, title_key};
use crate::organizer::archives::find_archives;
use crate::scan::walk::find_game_roots_detailed;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanOverrides {
    pub skip: Vec<PathBuf>,
    /// Key = `PlannedMove.from`.
    pub titles: HashMap<PathBuf, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportReason {
    NoCounterpart,
    OtherVersion,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MoveKind {
    Version,
    Archive,
    Import { reason: ImportReason },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMove {
    pub kind: MoveKind,
    pub from: PathBuf,
    pub to: PathBuf,
    pub title: String,
    pub version: Option<String>,
    pub label: Option<String>,
    pub engine: Option<Engine>,
    pub duplicate: bool,
    pub skipped: bool,
    pub extra_parts: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NonGame {
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "detail", rename_all = "camelCase")]
pub enum PlanProblem {
    SameFolder,
    TargetInsideSource,
    SourceInsideTarget,
    DifferentVolume,
    TargetLocked(String),
    Unreadable(String),
    /// Add folder: the source folder contains only archives, no extracted games.
    OnlyArchives,
    /// Add folder: nothing found that looks like a game.
    NoGames,
    /// Add folder: an earlier merge run is not finished (or left a `.pgl-copy` behind).
    UnfinishedRun,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorgPlan {
    pub id: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub moves: Vec<PlannedMove>,
    pub non_games: Vec<NonGame>,
    pub problems: Vec<PlanProblem>,
    #[serde(skip)]
    pub actions: Vec<Action>,
    /// (action index of an archive move, action indexes of the version moves the
    /// archive belongs to): the archive is skipped if all those versions failed.
    #[serde(skip)]
    pub archive_links: Vec<(usize, Vec<usize>)>,
}

impl ReorgPlan {
    pub fn blocked(&self) -> bool {
        !self.problems.is_empty()
    }
}

pub fn plan_reorganization(
    source: &Path,
    target: &Path,
    prior: &PriorIndex,
    overrides: &PlanOverrides,
    host: &str,
    today: &str,
    now: i64,
) -> ReorgPlan {
    let mut problems = Vec::new();
    let (s_in_t, t_in_s) = (is_within(source, target), is_within(target, source));
    if s_in_t && t_in_s {
        problems.push(PlanProblem::SameFolder);
    } else if t_in_s {
        problems.push(PlanProblem::TargetInsideSource);
    } else if s_in_t {
        problems.push(PlanProblem::SourceInsideTarget);
    }
    match same_volume(source, target) {
        Ok(true) => {}
        Ok(false) => problems.push(PlanProblem::DifferentVolume),
        Err(e) => problems.push(PlanProblem::Unreadable(format!("volume: {e}"))),
    }
    if let Ok(text) = fs::read_to_string(target.join(".launcher").join("lock")) {
        let holder = text.trim();
        if !holder.is_empty() && holder != host {
            problems.push(PlanProblem::TargetLocked(holder.to_string()));
        }
    }

    let mut plan = ReorgPlan {
        id: uuid::Uuid::new_v4().to_string(),
        source: source.to_path_buf(),
        target: target.to_path_buf(),
        moves: Vec::new(),
        non_games: Vec::new(),
        problems: Vec::new(),
        actions: Vec::new(),
        archive_links: Vec::new(),
    };

    let walk = match find_game_roots_detailed(source) {
        Ok(w) => w,
        Err(e) => {
            problems.push(PlanProblem::Unreadable(format!(
                "{}: {e}",
                source.display()
            )));
            plan.problems = problems;
            return plan;
        }
    };
    for p in &walk.unreadable {
        problems.push(PlanProblem::Unreadable(p.display().to_string()));
    }

    // Units (one version = one unit), deterministic by path.
    let mut units: Vec<UnitInfo> = walk
        .roots
        .iter()
        .map(|r| UnitInfo {
            unit: r.unit.clone(),
            root: r.path.clone(),
            engine: r.engine,
            name_source: r.name_source.clone(),
        })
        .collect();
    units.sort_by(|a, b| a.unit.cmp(&b.unit));
    units.dedup_by(|a, b| a.unit == b.unit);

    // Existing target games.
    let common = target.join("common");
    let mut taken_common: HashSet<String> = HashSet::new();
    let mut existing: HashMap<String, (String, GameManifest)> = HashMap::new();
    let mut known: HashMap<String, Vec<Option<String>>> = HashMap::new();
    let mut prior_known: HashMap<String, Vec<Option<String>>> = HashMap::new();
    if let Ok(rd) = fs::read_dir(&common) {
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            taken_common.insert(name.to_lowercase());
            if !e.path().is_dir() {
                continue;
            }
            match read_manifest(&e.path()) {
                Ok(Some(m)) => {
                    let key = title_key(&m.title);
                    known
                        .entry(key.clone())
                        .or_default()
                        .extend(m.versions.iter().map(|v| v.version.clone()));
                    existing.entry(key).or_insert((name, m));
                }
                Ok(None) => {}
                Err(err) => problems.push(PlanProblem::Unreadable(format!(
                    "{}: {err}",
                    e.path().join(MANIFEST_FILE).display()
                ))),
            }
        }
    }

    prior_known.clone_from(&known);

    // Versions per game.
    let mut groups: Vec<Group> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<VerEntry> = Vec::new();
    for u in &units {
        let mut parsed = parse_name(&u.name_source);
        if let Some(t) = overrides.titles.get(&u.unit) {
            parsed.title = t.clone();
        }
        let key = title_key(&parsed.title);
        let gi = *by_key.entry(key.clone()).or_insert_with(|| {
            let group = match existing.get(&key) {
                Some((dir, m)) => {
                    let mut taken = names_lower(&common.join(dir));
                    taken.extend(m.versions.iter().map(|v| v.folder.to_lowercase()));
                    Group {
                        title: m.title.clone(),
                        dir_name: dir.clone(),
                        is_new: false,
                        existing: Some(m.clone()),
                        taken,
                    }
                }
                None => Group {
                    title: parsed.title.clone(),
                    dir_name: unique_name(&sanitize_component(&parsed.title), &mut taken_common).0,
                    is_new: true,
                    existing: None,
                    taken: HashSet::new(),
                },
            };
            groups.push(group);
            groups.len() - 1
        });
        known.entry(key).or_default().push(parsed.version.clone());
        let g = &mut groups[gi];
        let (folder, duplicate) =
            unique_name(&version_folder_name(&parsed, &u.name_source), &mut g.taken);
        let to = common.join(&g.dir_name).join(&folder);
        let pv = prior.get(&u.root);
        let launch = pv
            .filter(|p| p.user_override)
            .and_then(|p| p.target.as_ref())
            .and_then(|t: &LaunchTarget| launch_to_manifest(&u.unit, t));
        let user_override = launch.is_some() && pv.is_some_and(|p| p.user_override);
        let skipped = overrides.skip.contains(&u.unit);
        plan.moves.push(PlannedMove {
            kind: MoveKind::Version,
            from: u.unit.clone(),
            to: to.clone(),
            title: parsed.title.clone(),
            version: parsed.version.clone(),
            label: parsed.label.clone(),
            engine: Some(u.engine),
            duplicate,
            skipped,
            extra_parts: Vec::new(),
        });
        entries.push(VerEntry {
            group: gi,
            from: u.unit.clone(),
            to,
            skipped,
            manifest: ManifestVersion {
                folder,
                version: parsed.version,
                label: parsed.label,
                engine: u.engine,
                launch,
                user_override,
                added_at: pv.map_or(now, |p| p.added_at),
                size_bytes: None,
                last_played: pv.and_then(|p| p.last_played),
                original_name: Some(u.name_source.clone()),
                source_archive: None,
                file_count: None,
                playtime_secs: 0,
                extra: Default::default(),
            },
        });
    }

    // Archives.
    let unit_paths: Vec<PathBuf> = units.iter().map(|u| u.unit.clone()).collect();
    let sets = find_archives(source, &unit_paths);
    let archive_dir = target.join("archive").join(today);
    let inbox_dir = target.join("inbox");
    let mut dest_taken: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    let mut archive_moves: Vec<ArchiveMove> = Vec::new();
    for set in &sets {
        let parsed = parse_name(&set.stem);
        let key = title_key(&parsed.title);
        let mut needs: Vec<PathBuf> = Vec::new();
        let kind = match known.get(&key).filter(|_| !key.is_empty()) {
            None => MoveKind::Import {
                reason: ImportReason::NoCounterpart,
            },
            Some(versions) => {
                let same = match &parsed.version {
                    Some(av) => versions
                        .iter()
                        .flatten()
                        .any(|v| compare_versions(av, v) == Ordering::Equal),
                    None => versions.len() == 1 && versions[0].is_none(),
                };
                if same {
                    let matches = |v: &Option<String>| match &parsed.version {
                        Some(av) => v
                            .as_deref()
                            .is_some_and(|v| compare_versions(av, v) == Ordering::Equal),
                        None => v.is_none(),
                    };
                    let on_disk = prior_known
                        .get(&key)
                        .is_some_and(|vs| vs.iter().any(matches));
                    if !on_disk {
                        needs = entries
                            .iter()
                            .filter(|e| !e.skipped && title_key(&groups[e.group].title) == key)
                            .filter(|e| matches(&e.manifest.version))
                            .map(|e| e.from.clone())
                            .collect();
                    }
                    MoveKind::Archive
                } else {
                    MoveKind::Import {
                        reason: ImportReason::OtherVersion,
                    }
                }
            }
        };
        let dest = if kind == MoveKind::Archive {
            &archive_dir
        } else {
            &inbox_dir
        };
        let taken = dest_taken
            .entry(dest.clone())
            .or_insert_with(|| names_lower(dest));
        let (names, duplicate) = (1..)
            .map(|n| {
                let stem = if n == 1 {
                    set.stem.clone()
                } else {
                    format!("{} ({n})", set.stem)
                };
                let names: Vec<String> = set
                    .parts
                    .iter()
                    .map(|(_, chain)| format!("{stem}{chain}"))
                    .collect();
                (names, n > 1)
            })
            .find(|(names, _)| names.iter().all(|n| !taken.contains(&n.to_lowercase())))
            .expect("oneindige reeks");
        taken.extend(names.iter().map(|n| n.to_lowercase()));
        let pairs: Vec<(PathBuf, PathBuf)> = set
            .parts
            .iter()
            .zip(&names)
            .map(|((from, _), n)| (from.clone(), dest.join(n)))
            .collect();
        let skipped = overrides.skip.contains(&pairs[0].0);
        plan.moves.push(PlannedMove {
            kind: kind.clone(),
            from: pairs[0].0.clone(),
            to: pairs[0].1.clone(),
            title: parsed.title,
            version: parsed.version,
            label: parsed.label,
            engine: None,
            duplicate,
            skipped,
            extra_parts: pairs[1..].iter().map(|p| p.0.clone()).collect(),
        });
        archive_moves.push(ArchiveMove {
            kind,
            skipped,
            pairs,
            needs,
        });
    }

    // Non-games.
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
    let archive_files: HashSet<&PathBuf> = archive_moves
        .iter()
        .flat_map(|a| a.pairs.iter().map(|p| &p.0))
        .collect();
    let mut containers: Vec<PathBuf> = batches.iter().cloned().collect();
    containers.push(source.to_path_buf());
    containers.sort();
    for c in containers {
        let Ok(rd) = fs::read_dir(&c) else {
            continue;
        };
        let mut items: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        items.sort();
        for path in items {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let top_special = c == source && TOP_SPECIAL.contains(&name.as_str());
            if top_special
                || path == target
                || unit_set.contains(&path)
                || batches.contains(&path)
                || archive_files.contains(&path)
            {
                continue;
            }
            plan.non_games.push(NonGame {
                is_dir: path.is_dir(),
                path,
            });
        }
    }

    // Actions.
    if problems.is_empty() {
        let mut actions = Vec::new();
        let mut version_seq: HashMap<PathBuf, usize> = HashMap::new();
        let mut archive_links: Vec<(usize, Vec<usize>)> = Vec::new();
        let mkdir = |actions: &mut Vec<Action>, p: PathBuf| {
            if !p.exists() {
                actions.push(Action::MkDir { path: p });
            }
        };
        let live_versions = entries.iter().any(|e| !e.skipped);
        if live_versions {
            mkdir(&mut actions, common.clone());
        }
        let live =
            |k: &dyn Fn(&MoveKind) -> bool| archive_moves.iter().any(|a| !a.skipped && k(&a.kind));
        if live(&|k| matches!(k, MoveKind::Import { .. })) {
            mkdir(&mut actions, inbox_dir.clone());
        }
        if live(&|k| *k == MoveKind::Archive) {
            mkdir(&mut actions, target.join("archive"));
            mkdir(&mut actions, archive_dir.clone());
        }
        for (gi, g) in groups.iter().enumerate() {
            let mine: Vec<&VerEntry> = entries
                .iter()
                .filter(|e| e.group == gi && !e.skipped)
                .collect();
            if mine.is_empty() {
                continue;
            }
            if g.is_new {
                mkdir(&mut actions, common.join(&g.dir_name));
            }
            for e in mine {
                version_seq.insert(e.from.clone(), actions.len());
                actions.push(Action::Move {
                    from: e.from.clone(),
                    to: e.to.clone(),
                });
            }
        }
        // Archives after the versions: an archive may only come along if its version was moved.
        for a in archive_moves.iter().filter(|a| !a.skipped) {
            let needs: Vec<usize> = a
                .needs
                .iter()
                .filter_map(|p| version_seq.get(p).copied())
                .collect();
            for (from, to) in &a.pairs {
                if !needs.is_empty() {
                    archive_links.push((actions.len(), needs.clone()));
                }
                actions.push(Action::Move {
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
        for (gi, g) in groups.iter().enumerate() {
            let mine: Vec<&VerEntry> = entries
                .iter()
                .filter(|e| e.group == gi && !e.skipped)
                .collect();
            if mine.is_empty() {
                continue;
            }
            let mut m = g.existing.clone().unwrap_or_else(|| GameManifest {
                schema: MANIFEST_SCHEMA,
                id: new_game_id(),
                title: g.title.clone(),
                versions: Vec::new(),
                default_version: None,
                save_dir_override: None,
                sources: Vec::new(),
                tags: Vec::new(),
                description: None,
                developer: None,
                last_played: None,
                playtime_secs: 0,
                added_at: now,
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
            });
            m.versions.extend(mine.iter().map(|e| e.manifest.clone()));
            m.last_played = m
                .versions
                .iter()
                .filter_map(|v| v.last_played)
                .chain(m.last_played)
                .max();
            actions.push(Action::WriteManifest {
                path: common.join(&g.dir_name).join(MANIFEST_FILE),
                json: to_json(&m),
            });
        }
        plan.actions = actions;
        plan.archive_links = archive_links;
    }
    plan.problems = problems;
    plan
}

/// Only at the top level of the source never shown as "non-game".
const TOP_SPECIAL: [&str; 5] = [".launcher", "inbox", "staging", "archive", "common"];

struct UnitInfo {
    unit: PathBuf,
    root: PathBuf,
    engine: Engine,
    name_source: String,
}

struct Group {
    title: String,
    dir_name: String,
    is_new: bool,
    existing: Option<GameManifest>,
    taken: HashSet<String>,
}

struct VerEntry {
    group: usize,
    from: PathBuf,
    to: PathBuf,
    skipped: bool,
    manifest: ManifestVersion,
}

struct ArchiveMove {
    kind: MoveKind,
    skipped: bool,
    pairs: Vec<(PathBuf, PathBuf)>,
    /// Source paths of the versions in this plan that an archive belongs to (only for `Archive`,
    /// and only if the counterpart is not already in the target).
    needs: Vec<PathBuf>,
}

fn names_lower(dir: &Path) -> HashSet<String> {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::make_messy_library;
    use crate::manifest::{ManifestLaunch, PriorVersion};
    use crate::test_support::make_tree;
    use std::fs;

    const TODAY: &str = "2026-11-30";

    struct Env {
        _d: tempfile::TempDir,
        src: PathBuf,
        t: PathBuf,
    }

    fn env_with(f: impl FnOnce(&Path)) -> Env {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        let t = d.path().join("T");
        f(&src);
        Env { _d: d, src, t }
    }

    fn messy() -> Env {
        env_with(make_messy_library)
    }

    fn plan_with(e: &Env, prior: &PriorIndex, o: &PlanOverrides) -> ReorgPlan {
        plan_reorganization(&e.src, &e.t, prior, o, "ME", TODAY, 100)
    }

    fn plan(e: &Env) -> ReorgPlan {
        plan_with(e, &PriorIndex::new(), &PlanOverrides::default())
    }

    fn rel(p: &Path, base: &Path) -> String {
        p.strip_prefix(base).unwrap().to_string_lossy().into_owned()
    }

    fn mv<'a>(p: &'a ReorgPlan, e: &Env, from: &str) -> &'a PlannedMove {
        p.moves
            .iter()
            .find(|m| m.from == e.src.join(from))
            .unwrap_or_else(|| panic!("geen move voor {from}"))
    }

    fn all_paths(root: &Path) -> Vec<PathBuf> {
        fn go(d: &Path, out: &mut Vec<PathBuf>) {
            if let Ok(rd) = fs::read_dir(d) {
                for e in rd.flatten() {
                    out.push(e.path());
                    if e.path().is_dir() {
                        go(&e.path(), out);
                    }
                }
            }
        }
        let mut v = Vec::new();
        go(root, &mut v);
        v.sort();
        v
    }

    #[test]
    fn plans_messy_library() {
        let e = messy();
        let p = plan(&e);
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        let expected = [
            ("Batch nov\\Alpha_v1", "common\\Alpha\\1"),
            ("Batch nov\\Beta-0.2", "common\\Beta\\0.2"),
            ("Summertime V1", "common\\Summertime\\1"),
            ("Summertime V2", "common\\Summertime\\2"),
            ("FarmDystopia[0.0.3]", "common\\FarmDystopia\\0.0.3"),
            (
                "Satani_Kasumi_cant_Live_Without_You-v1.12",
                "common\\Satani Kasumi cant Live Without You\\1.12",
            ),
            (
                "ShamelessGensokyoRoom",
                "common\\ShamelessGensokyoRoom\\ShamelessGensokyoRoom",
            ),
            (
                "Case Files ~The Wife~",
                "common\\Case Files ~The Wife~\\Case Files ~The Wife~",
            ),
            (
                "The world after silence v.0.8",
                "common\\The world after silence\\0.8",
            ),
            (
                "Nursey_Clicker_Final",
                "common\\Nursey Clicker\\Nursey_Clicker_Final",
            ),
        ];
        let versions: Vec<_> = p
            .moves
            .iter()
            .filter(|m| m.kind == MoveKind::Version)
            .collect();
        assert_eq!(versions.len(), 10);
        assert!(versions.iter().all(|m| !m.duplicate));
        for (from, to) in expected {
            let m = mv(&p, &e, from);
            assert_eq!(rel(&m.to, &e.t), to, "{from}");
        }
    }

    #[test]
    fn classifies_archives() {
        let e = messy();
        let p = plan(&e);
        let m = mv(&p, &e, "Summertime V2.zip");
        assert_eq!(m.kind, MoveKind::Archive);
        assert_eq!(
            m.to,
            e.t.join("archive").join(TODAY).join("Summertime V2.zip")
        );
        let m = mv(&p, &e, "Summertime V3.zip");
        assert_eq!(
            m.kind,
            MoveKind::Import {
                reason: ImportReason::OtherVersion
            }
        );
        assert_eq!(m.to, e.t.join("inbox").join("Summertime V3.zip"));
        let m = mv(&p, &e, "Mamatomo.zip");
        assert_eq!(
            m.kind,
            MoveKind::Import {
                reason: ImportReason::NoCounterpart
            }
        );
    }

    #[test]
    fn multipart_moves_together() {
        let e = messy();
        let p = plan(&e);
        let m = mv(&p, &e, "BigGame.part1.rar");
        assert_eq!(m.extra_parts, vec![e.src.join("BigGame.part2.rar")]);
        assert!(
            !p.moves
                .iter()
                .any(|m| m.from == e.src.join("BigGame.part2.rar"))
        );
        for n in ["BigGame.part1.rar", "BigGame.part2.rar"] {
            assert!(p.actions.contains(&Action::Move {
                from: e.src.join(n),
                to: e.t.join("inbox").join(n)
            }));
        }
    }

    #[test]
    fn zip_inside_game_root_is_not_an_archive() {
        let e = messy();
        let p = plan(&e);
        let inner = e.src.join("Summertime V2").join("game").join("extras.zip");
        assert!(!p.moves.iter().any(|m| m.from == inner));
    }

    #[test]
    fn non_games_listed() {
        let e = messy();
        let p = plan(&e);
        let mut got: Vec<String> = p.non_games.iter().map(|n| rel(&n.path, &e.src)).collect();
        got.sort();
        let mut want = vec![
            "Batch nov\\notes.txt",
            "pdf-pages-to-jpg",
            "Guide love and ledger.pdf",
            "_CommonRedist",
        ];
        want.sort();
        assert_eq!(got, want);
        let dir = p
            .non_games
            .iter()
            .find(|n| n.path.ends_with("_CommonRedist"))
            .unwrap();
        assert!(dir.is_dir);
    }

    #[test]
    fn actions_order() {
        let e = messy();
        let p = plan(&e);
        assert!(matches!(p.actions[0], Action::MkDir { .. }));
        let last_move = p
            .actions
            .iter()
            .rposition(|a| matches!(a, Action::Move { .. }))
            .unwrap();
        let first_manifest = p
            .actions
            .iter()
            .position(|a| matches!(a, Action::WriteManifest { .. }))
            .unwrap();
        assert!(first_manifest > last_move);
        let mut made: HashSet<PathBuf> = HashSet::new();
        for a in &p.actions {
            match a {
                Action::MkDir { path } => {
                    made.insert(path.clone());
                }
                Action::Move { to, .. } => {
                    let parent = to.parent().unwrap();
                    assert!(
                        made.contains(parent) || parent.exists(),
                        "ouder ontbreekt: {}",
                        parent.display()
                    );
                }
                Action::WriteManifest { path, .. } => {
                    assert!(made.contains(path.parent().unwrap()));
                }
            }
        }
    }

    #[test]
    fn writes_nothing() {
        let e = messy();
        let before = all_paths(e._d.path());
        let _ = plan(&e);
        assert_eq!(all_paths(e._d.path()), before);
        assert!(!e.t.exists());
    }

    #[test]
    fn duplicate_version_gets_suffix() {
        let e = env_with(|s| make_tree(s, &["Summertime V2/S.exe", "Summertime_v2/S.exe"]));
        let p = plan(&e);
        let a = mv(&p, &e, "Summertime V2");
        let b = mv(&p, &e, "Summertime_v2");
        let mut tos = [rel(&a.to, &e.t), rel(&b.to, &e.t)];
        tos.sort();
        assert_eq!(tos, ["common\\Summertime\\2", "common\\Summertime\\2 (2)"]);
        assert_eq!(a.duplicate as u8 + b.duplicate as u8, 1);
        assert!(b.duplicate || a.duplicate);
        let dup = if a.duplicate { a } else { b };
        assert!(rel(&dup.to, &e.t).ends_with("2 (2)"));
    }

    #[test]
    fn existing_target_game_merges() {
        let e = env_with(|s| make_tree(s, &["Summertime V1/S.exe"]));
        let game = e.t.join("common").join("Summertime");
        fs::create_dir_all(game.join("1")).unwrap();
        let existing = GameManifest {
            schema: MANIFEST_SCHEMA,
            id: "abc".into(),
            title: "Summertime".into(),
            versions: vec![ManifestVersion {
                folder: "1".into(),
                version: Some("1".into()),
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
            }],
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
        fs::write(game.join(MANIFEST_FILE), to_json(&existing)).unwrap();
        let p = plan(&e);
        let m = mv(&p, &e, "Summertime V1");
        assert_eq!(m.to, game.join("1 (2)"));
        assert!(m.duplicate);
        assert!(!p.actions.contains(&Action::MkDir { path: game.clone() }));
        assert!(!p.actions.contains(&Action::MkDir {
            path: e.t.join("common")
        }));
        let json = p
            .actions
            .iter()
            .find_map(|a| match a {
                Action::WriteManifest { path, json } if *path == game.join(MANIFEST_FILE) => {
                    Some(json.clone())
                }
                _ => None,
            })
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["id"], "abc");
        assert_eq!(v["versions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn prior_override_rebased() {
        let e = messy();
        let root = e.src.join("Summertime V2");
        let mut prior = PriorIndex::new();
        prior.insert(
            root.clone(),
            PriorVersion {
                target: Some(LaunchTarget::Exe(root.join("Summertime.exe"))),
                user_override: true,
                last_played: Some(500),
                added_at: 7,
            },
        );
        let p = plan_with(&e, &prior, &PlanOverrides::default());
        let game = e.t.join("common").join("Summertime");
        let json = p
            .actions
            .iter()
            .find_map(|a| match a {
                Action::WriteManifest { path, json } if *path == game.join(MANIFEST_FILE) => {
                    Some(json.clone())
                }
                _ => None,
            })
            .unwrap();
        let m: GameManifest = serde_json::from_str(&json).unwrap();
        let v = m.versions.iter().find(|v| v.folder == "2").unwrap();
        assert_eq!(v.launch, Some(ManifestLaunch::Exe("Summertime.exe".into())));
        assert!(v.user_override);
        assert_eq!(v.last_played, Some(500));
        assert_eq!(v.added_at, 7);
        assert_eq!(m.last_played, Some(500));
    }

    #[test]
    fn overrides_skip_and_title() {
        let e = messy();
        let mut o = PlanOverrides::default();
        let nursey = e.src.join("Nursey_Clicker_Final");
        o.skip.push(nursey.clone());
        o.titles.insert(
            e.src.join("ShamelessGensokyoRoom"),
            "Shameless Gensokyo Room".into(),
        );
        let p = plan_with(&e, &PriorIndex::new(), &o);
        let m = mv(&p, &e, "Nursey_Clicker_Final");
        assert!(m.skipped);
        let touches = |a: &Action| match a {
            Action::Move { from, .. } => *from == nursey,
            _ => false,
        };
        assert!(!p.actions.iter().any(touches));
        let m = mv(&p, &e, "ShamelessGensokyoRoom");
        assert_eq!(
            rel(&m.to, &e.t),
            "common\\Shameless Gensokyo Room\\ShamelessGensokyoRoom"
        );
    }

    #[test]
    fn problems_block() {
        let e = messy();
        let t = e.src.join("Pgames");
        let p = plan_reorganization(
            &e.src,
            &t,
            &PriorIndex::new(),
            &PlanOverrides::default(),
            "ME",
            TODAY,
            1,
        );
        assert_eq!(p.problems, vec![PlanProblem::TargetInsideSource]);
        assert!(p.actions.is_empty());
        assert!(p.blocked());
        assert!(!p.moves.is_empty());

        fs::create_dir_all(e.t.join(".launcher")).unwrap();
        fs::write(e.t.join(".launcher").join("lock"), "OTHER-PC").unwrap();
        let p = plan(&e);
        assert_eq!(
            p.problems,
            vec![PlanProblem::TargetLocked("OTHER-PC".into())]
        );

        let p = plan_reorganization(
            &e.src,
            &e.src,
            &PriorIndex::new(),
            &PlanOverrides::default(),
            "ME",
            TODAY,
            1,
        );
        assert_eq!(p.problems, vec![PlanProblem::SameFolder]);
        let p = plan_reorganization(
            &e.src,
            e.src.parent().unwrap(),
            &PriorIndex::new(),
            &PlanOverrides::default(),
            "ME",
            TODAY,
            1,
        );
        assert_eq!(p.problems, vec![PlanProblem::SourceInsideTarget]);
    }

    #[test]
    fn archives_only_in_source_or_batch_folders() {
        let e = env_with(|s| {
            make_tree(
                s,
                &[
                    "Batch/A_v1/A.exe",
                    "Batch/B_v1/B.exe",
                    "Batch/A_v1.zip",
                    "Misc/x.zip",
                    "__MACOSX/._x.zip",
                    "_CommonRedist/x.zip",
                    "top.zip",
                ],
            )
        });
        let p = plan(&e);
        let mut froms: Vec<String> = p
            .moves
            .iter()
            .filter(|m| m.kind != MoveKind::Version)
            .map(|m| rel(&m.from, &e.src))
            .collect();
        froms.sort();
        assert_eq!(froms, ["Batch\\A_v1.zip", "top.zip"]);
        assert_eq!(
            mv(&p, &e, "Batch\\A_v1.zip").kind,
            MoveKind::Archive,
            "zelfde game en versie"
        );
        let ng: Vec<String> = p.non_games.iter().map(|n| rel(&n.path, &e.src)).collect();
        for n in ["Misc", "__MACOSX", "_CommonRedist"] {
            assert!(ng.contains(&n.to_string()), "{n} in {ng:?}");
        }
    }

    #[test]
    fn special_windows_names() {
        let e = env_with(|s| make_tree(s, &["CON v1/CON.exe"]));
        let p = plan(&e);
        let m = mv(&p, &e, "CON v1");
        assert_eq!(m.to, e.t.join("common").join("CON_").join("1"));
    }

    #[test]
    fn archives_follow_versions_and_link_counterpart() {
        let e = messy();
        let p = plan(&e);
        let common = e.t.join("common");
        let archive = e.t.join("archive");
        let zip = p
            .actions
            .iter()
            .position(
                |a| matches!(a, Action::Move { from, .. } if from.ends_with("Summertime V2.zip")),
            )
            .unwrap();
        let last_version = p
            .actions
            .iter()
            .rposition(|a| matches!(a, Action::Move { to, .. } if to.starts_with(&common)))
            .unwrap();
        assert!(zip > last_version);
        let (_, needs) = p.archive_links.iter().find(|(a, _)| *a == zip).unwrap();
        assert!(!needs.is_empty());
        assert!(needs.iter().all(|n| matches!(
            &p.actions[*n],
            Action::Move { from, .. } if from.ends_with("Summertime V2")
        )));
        // Only archive moves have a link (imports do not).
        assert!(p.archive_links.iter().all(|(a, _)| matches!(
            &p.actions[*a],
            Action::Move { to, .. } if to.starts_with(&archive)
        )));
    }

    #[test]
    fn plan_serializes_camel_case() {
        let e = messy();
        let p = plan(&e);
        let v = serde_json::to_value(&p).unwrap();
        assert!(v["nonGames"].is_array());
        assert!(v.get("actions").is_none());
        let m = v["moves"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["kind"]["type"] == "import")
            .unwrap();
        assert!(m["kind"]["reason"].is_string());
        assert!(m["extraParts"].is_array());
    }

    #[test]
    fn merge_keeps_provenance_of_existing_versions() {
        let e = env_with(|s| make_tree(s, &["Summertime V1/S.exe"]));
        let game = e.t.join("common").join("Summertime");
        fs::create_dir_all(game.join("1")).unwrap();
        let mut existing: GameManifest = serde_json::from_str(
            r#"{"schema":1,"id":"abc","title":"Summertime","addedAt":1,"versions":[
            {"folder":"1","version":"1","label":null,"engine":"unknown","addedAt":1,
             "sourceArchive":"archive\\2026-11-30\\S v1.rar","fileCount":42}]}"#,
        )
        .unwrap();
        existing.versions[0].added_at = 1;
        fs::write(game.join(MANIFEST_FILE), to_json(&existing)).unwrap();
        let p = plan(&e);
        let json = p
            .actions
            .iter()
            .find_map(|a| match a {
                Action::WriteManifest { path, json } if *path == game.join(MANIFEST_FILE) => {
                    Some(json.clone())
                }
                _ => None,
            })
            .unwrap();
        let m: GameManifest = serde_json::from_str(&json).unwrap();
        let old = m.versions.iter().find(|v| v.folder == "1").unwrap();
        assert_eq!(
            old.source_archive.as_deref(),
            Some(r"archive\2026-11-30\S v1.rar")
        );
        assert_eq!(old.file_count, Some(42));
    }
}
