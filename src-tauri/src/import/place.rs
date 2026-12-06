//! Import pipeline, part 2: placing with a journal and recovery after a crash.
//!
//! The commit point is the single `safe_rename` of the version folder from staging to `common`. Before
//! that, `common` is at most one new, empty game folder richer (and when replacing, the old version has been
//! moved to the archive; that is rolled back if the commit point is not reached).
//! After a crash `recover_placing` rolls back to "never started" or forward to "done".
//! The caller holds the library mutex.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::archive_clean::{REPLACED_DIR, open_log};
use super::matching::content_signature;
use super::pipeline::{Env, Prepared, Target, safe_component};
use super::queue::{AttentionReason, ImportJob, ImportResult, JobState, PlacedGame};
use super::saves::{SavesReport, copy_saves};
use super::staging::remove_staging;
use super::{import_dir, valid_job_id};
use crate::attachments::{ATTACH_DIR, LEGACY_ATTACH_DIR};
use crate::foldernames::{unique_file_name, unique_name};
use crate::fsops::{copy_new_file, extended, is_within, safe_rename, write_atomic};
use crate::i18n::tr;
use crate::journal::{
    Action, EntryState, Journal, Record, RunEntry, RunState, load_run, read_jsonl, replay,
};
use crate::manifest::{
    GameManifest, MANIFEST_FILE, MANIFEST_SCHEMA, ManifestVersion, new_game_id, read_manifest,
    to_json,
};
use crate::organizer::archives::split_archive_name;
use crate::organizer::exec::{Outcome, reconcile_pending};

/// `<lib>\.launcher\import\journal`
pub fn import_journal_dir(lib: &Path) -> PathBuf {
    import_dir(lib).join("journal")
}

fn journal_path(lib: &Path, id: &str) -> PathBuf {
    import_journal_dir(lib).join(format!("{id}.jsonl"))
}

fn plan_path(lib: &Path, id: &str) -> PathBuf {
    import_journal_dir(lib).join(format!("{id}.plan.json"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum CrashPoint {
    /// After the preparatory `MkDir`s, before the commit point.
    BeforeCommit,
    /// Right after the commit move, before the `Done` record.
    AfterCommit,
}

/// The full action plan; written before `Begin` so recovery can finish it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanFile {
    actions: Vec<Action>,
    /// Index of the first commit move.
    commit_seq: usize,
    /// Index of the first archive action (== `actions.len()` for an external archive).
    archive_start: usize,
    /// Per item: first action and commit move (rollback per item).
    segments: Vec<Segment>,
    /// Contents of the game.json files as they were at planning time (`None` = did not exist).
    bases: Vec<(PathBuf, Option<String>)>,
    result: ImportResult,
    /// Dragged parts on another drive: (original, target in the archive, size according to the
    /// queue). Copied after placement, verified and only then deleted (with a journal line).
    #[serde(default)]
    external_copies: Vec<(PathBuf, PathBuf, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Segment {
    start: usize,
    commit: usize,
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(extended(p)).is_ok()
}

fn is_dir(p: &Path) -> bool {
    fs::metadata(extended(p)).is_ok_and(|m| m.is_dir())
}

fn place_failed(detail: impl Into<String>) -> AttentionReason {
    AttentionReason::PlaceFailed {
        detail: detail.into(),
    }
}

enum Stop {
    #[cfg_attr(not(test), allow(dead_code))]
    Crash,
    Attn {
        reason: AttentionReason,
        /// Has the commit point been reached (then staging is no longer complete)?
        committed: bool,
    },
}

fn attn(reason: AttentionReason) -> Stop {
    Stop::Attn {
        reason,
        committed: false,
    }
}

struct Placed {
    result: ImportResult,
    archive_failed: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Plan

/// Names that already exist in `dir` (lowercase) plus what this plan adds to them.
fn names_in(dir: &Path) -> HashSet<String> {
    fs::read_dir(extended(dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect()
}

struct PlanBuilder {
    actions: Vec<Action>,
    planned_dirs: HashSet<String>,
}

impl PlanBuilder {
    /// Only folders that do not exist now: during recovery "exists" then means "created by us".
    fn mkdir(&mut self, p: &Path) {
        let key = p.to_string_lossy().to_lowercase();
        if !exists(p) && self.planned_dirs.insert(key) {
            self.actions.push(Action::MkDir {
                path: p.to_path_buf(),
            });
        }
    }
    fn mv(&mut self, from: &Path, to: &Path) {
        self.actions.push(Action::Move {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        });
    }
}

fn split_file_name(name: &str) -> (String, String) {
    match split_archive_name(name) {
        Some(x) => x,
        None => match name.rfind('.') {
            Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.to_string(), String::new()),
        },
    }
}

fn load_manifest_for_place(game_dir: &Path) -> Result<GameManifest, AttentionReason> {
    match read_manifest(game_dir) {
        Ok(Some(m)) => Ok(m),
        Ok(None) => Err(place_failed(tr(
            "place.manifest_missing",
            &[("path", &game_dir.display().to_string())],
        ))),
        Err(e) => Err(place_failed(tr(
            "place.manifest_unreadable",
            &[
                ("path", &game_dir.display().to_string()),
                ("error", &e.to_string()),
            ],
        ))),
    }
}

fn build_plan(
    job: &ImportJob,
    prepared: &Prepared,
    env: &Env,
    reports: &[Option<SavesReport>],
) -> Result<PlanFile, AttentionReason> {
    let lib = env.lib;
    let common = lib.join("common");
    let archive_root = lib.join("archive");
    let archive_today = archive_root.join(env.today);
    let mut b = PlanBuilder {
        actions: Vec::new(),
        planned_dirs: HashSet::new(),
    };
    let mut commit_seq: Option<usize> = None;
    let mut segments: Vec<Segment> = Vec::new();
    let mut bases: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut result = ImportResult::default();
    let mut manifests: Vec<(String, GameManifest)> = Vec::new();
    let mut replaced_names: Vec<(PathBuf, HashSet<String>)> = Vec::new();

    // Target names of the archive (for `sourceArchive` in game.json).
    let mut archive_moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    // Dragged file that may go to the archive afterwards: only if it is not already in the library.
    let mut copy_mode = false;
    let mut drop_warning: Option<String> = None;
    let move_external = job.external && job.move_after && env.move_dropped;
    if !job.external || move_external {
        let taken = names_in(&archive_today);
        let split: Vec<(String, String)> = job
            .parts
            .iter()
            .map(|p| {
                split_file_name(
                    &p.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            })
            .collect();
        let n = (1u32..)
            .find(|n| {
                split.iter().all(|(stem, chain)| {
                    let name = if *n == 1 {
                        format!("{stem}{chain}")
                    } else {
                        format!("{stem} ({n}){chain}")
                    };
                    !taken.contains(&name.to_lowercase())
                })
            })
            .expect("oneindige reeks");
        for (p, (stem, chain)) in job.parts.iter().zip(&split) {
            let name = if n == 1 {
                format!("{stem}{chain}")
            } else {
                format!("{stem} ({n}){chain}")
            };
            archive_moves.push((p.path.clone(), archive_today.join(name)));
        }
    }
    if move_external {
        if job.parts.iter().any(|p| is_within(&p.path, lib)) {
            archive_moves.clear();
            drop_warning = Some(tr("place.drop_inside_library", &[]));
        } else {
            let mut all_same = true;
            for p in &job.parts {
                match (env.same_volume)(&p.path, lib) {
                    Ok(same) => all_same &= same,
                    Err(e) => {
                        archive_moves.clear();
                        drop_warning = Some(e.to_string());
                        break;
                    }
                }
            }
            copy_mode = !archive_moves.is_empty() && !all_same;
        }
    }
    let source_archive: Option<String> = archive_moves.first().map(|(_, to)| {
        format!(
            "archive\\{}\\{}",
            env.today,
            to.file_name().unwrap_or_default().to_string_lossy()
        )
    });
    if let Some((_, to)) = archive_moves.first() {
        result.archived_to = Some(to.clone());
    }
    if let Some(reason) = &drop_warning {
        result
            .warnings
            .push(tr("place.drop_not_moved", &[("reason", reason)]));
    }

    for (idx, item) in prepared.items.iter().enumerate() {
        let (game_folder, version_folder) =
            (item.target.game_folder(), item.target.version_folder());
        let game_dir = common.join(game_folder);
        let vdest = game_dir.join(version_folder);
        let seg_start = b.actions.len();
        if !safe_component(game_folder)
            || !safe_component(version_folder)
            || !is_within(&vdest, &game_dir)
            || !is_within(&game_dir, &common)
        {
            return Err(place_failed(tr(
                "place.invalid_target",
                &[("game", game_folder), ("version", version_folder)],
            )));
        }
        let is_new_game = matches!(item.target, Target::NewGame { .. });

        // Keep the manifest in memory (multiple items can touch the same game).
        if !manifests.iter().any(|(f, _)| f == game_folder) {
            let m = if is_new_game {
                if exists(&game_dir) {
                    return Err(place_failed(tr(
                        "place.game_folder_exists",
                        &[("path", &game_dir.display().to_string())],
                    )));
                }
                GameManifest {
                    schema: MANIFEST_SCHEMA,
                    id: new_game_id(),
                    title: item.identity.title.clone(),
                    versions: Vec::new(),
                    default_version: None,
                    save_dir_override: None,
                    sources: Vec::new(),
                    tags: Vec::new(),
                    description: None,
                    developer: None,
                    last_played: None,
                    playtime_secs: 0,
                    added_at: env.now,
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
            } else {
                let m = load_manifest_for_place(&game_dir)?;
                bases.push((
                    game_dir.join(MANIFEST_FILE),
                    fs::read_to_string(extended(&game_dir.join(MANIFEST_FILE))).ok(),
                ));
                m
            };
            manifests.push((game_folder.to_string(), m));
        }

        if is_new_game {
            b.mkdir(&game_dir);
        }
        let mut last_played = None;
        let mut playtime_secs = 0;
        let mut previous_version = None;
        if let Target::Replace { .. } = &item.target {
            let old = game_dir.join(version_folder);
            if !is_dir(&old) {
                return Err(place_failed(tr(
                    "place.replace_missing",
                    &[("path", &old.display().to_string())],
                )));
            }
            let vroot = archive_today.join(REPLACED_DIR).join(game_folder);
            b.mkdir(&archive_root);
            b.mkdir(&archive_today);
            b.mkdir(&archive_today.join(REPLACED_DIR));
            b.mkdir(&vroot);
            let pos = match replaced_names.iter().position(|(d, _)| *d == vroot) {
                Some(p) => p,
                None => {
                    replaced_names.push((vroot.clone(), names_in(&vroot)));
                    replaced_names.len() - 1
                }
            };
            let (name, _) = unique_name(version_folder, &mut replaced_names[pos].1);
            b.mv(&old, &vroot.join(name));
            let old_entry = manifests
                .iter()
                .find(|(f, _)| f == game_folder)
                .and_then(|(_, m)| m.versions.iter().find(|v| v.folder == version_folder));
            last_played = old_entry.and_then(|v| v.last_played);
            // Play time of the replaced version is kept (the game total does not change).
            playtime_secs = old_entry.map_or(0, |v| v.playtime_secs);
        }
        // Commit point.
        commit_seq.get_or_insert(b.actions.len());
        segments.push(Segment {
            start: seg_start,
            commit: b.actions.len(),
        });
        b.mv(&item.found.unit, &vdest);

        // Attachments (to the first item).
        let mut extras_n = 0;
        if idx == 0 && !prepared.extras.is_empty() {
            let bij = game_dir.join(ATTACH_DIR);
            let legacy = game_dir.join(LEGACY_ATTACH_DIR);
            // A link (junction/symlink/reparse point) is never followed or moved.
            let kind = |p: &Path| {
                fs::symlink_metadata(extended(p)).ok().map(|m| {
                    let link = m.file_type().is_symlink() || crate::attachments::is_reparse(&m);
                    (m.is_dir() && !link, link)
                })
            };
            let (bij_real, bij_link) = kind(&bij).unwrap_or((false, false));
            let (legacy_real, _) = kind(&legacy).unwrap_or((false, false));
            if bij_link {
                return Err(place_failed(tr(
                    "place.attachments_link",
                    &[("path", &bij.display().to_string())],
                )));
            }
            let mut taken = names_in(&bij);
            if legacy_real {
                taken.extend(names_in(&legacy));
            }
            if !bij_real && !exists(&bij) && legacy_real {
                // Only the old `_bijlagen` exists: rename it first (without overwriting).
                b.mv(&legacy, &bij);
            } else {
                b.mkdir(&bij);
            }
            for extra in &prepared.extras {
                let name = extra
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (stem, chain) = split_file_name(&name);
                let (unique, _) = unique_file_name(&stem, &chain, &mut taken);
                b.mv(extra, &bij.join(unique));
                extras_n += 1;
            }
        }

        // Update the manifest.
        let (size, files) = {
            let (f, s) = content_signature(&item.found.unit);
            (s, f)
        };
        let entry = ManifestVersion {
            folder: version_folder.to_string(),
            version: item.identity.version.clone(),
            label: item.identity.label.clone(),
            engine: item.found.engine,
            launch: None,
            user_override: false,
            added_at: env.now,
            size_bytes: Some(size),
            last_played,
            original_name: Some(item.identity.original.clone()),
            source_archive: source_archive.clone(),
            file_count: Some(files),
            playtime_secs,
            extra: Default::default(),
        };
        let m = &mut manifests
            .iter_mut()
            .find(|(f, _)| f == game_folder)
            .expect("zojuist toegevoegd")
            .1;
        // For an existing game: the newest local version before this import (for "a → b").
        if !is_new_game && !matches!(item.target, Target::Replace { .. }) {
            previous_version = crate::library::newest_folder(m).map(|v| v.folder.clone());
        }
        match m.versions.iter().position(|v| v.folder == version_folder) {
            Some(i) if matches!(item.target, Target::Replace { .. }) => m.versions[i] = entry,
            Some(_) => {
                return Err(place_failed(tr(
                    "place.version_in_manifest",
                    &[("folder", version_folder)],
                )));
            }
            None => m.versions.push(entry),
        }
        // A new local version: the version of each source counts as the baseline from now on for the
        // "other version" label.
        for s in &mut m.sources {
            s.baseline_version = s.version.clone();
        }
        // After the last item of this game comes the WriteManifest (below, per item;
        // a second item for the same game rewrites the updated contents).
        b.actions.push(Action::WriteManifest {
            path: game_dir.join(MANIFEST_FILE),
            json: to_json(m),
        });

        let rep = reports.get(idx).and_then(|r| r.as_ref());
        result.placed.push(PlacedGame {
            title: item.identity.title.clone(),
            game_folder: game_folder.to_string(),
            version_folder: version_folder.to_string(),
            new_game: is_new_game,
            previous_version,
            saves_copied: rep.map_or(0, |r| r.copied.len()),
            saves_skipped: rep.map_or(0, |r| r.skipped_existing.len()),
            saves_note: rep.and_then(|r| r.note.clone()),
            extras: extras_n,
        });
    }

    let archive_start = b.actions.len();
    if !archive_moves.is_empty() {
        b.mkdir(&archive_root);
        b.mkdir(&archive_today);
        if !copy_mode {
            for (from, to) in &archive_moves {
                b.mv(from, to);
            }
        }
    }
    let external_copies: Vec<(PathBuf, PathBuf, u64)> = if copy_mode {
        archive_moves
            .iter()
            .zip(&job.parts)
            .map(|((from, to), part)| (from.clone(), to.clone(), part.size))
            .collect()
    } else {
        Vec::new()
    };
    Ok(PlanFile {
        actions: b.actions,
        commit_seq: commit_seq.unwrap_or(0),
        archive_start,
        segments,
        bases,
        result,
        external_copies,
    })
}

/// One line in `deletions.jsonl` (same journal as the archive cleanup).
#[derive(Serialize)]
struct OriginalLine<'a> {
    at: i64,
    id: &'a str,
    file: String,
    size: u64,
    mode: &'a str,
    version: Option<String>,
    step: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn file_name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Is this a regular file (not a symlink/junction) with exactly this size?
fn plain_file_of_size(p: &Path, size: u64) -> bool {
    use std::os::windows::fs::MetadataExt;
    fs::symlink_metadata(extended(p)).is_ok_and(|m| {
        m.is_file()
            && !m.file_type().is_symlink()
            && m.file_attributes() & 0x400 == 0
            && m.len() == size
    })
}

/// Dragged parts from another drive to the archive: first copy everything, then verify each part,
/// and only then delete the originals (journal line before and after each deleted file).
/// If a copy or verification fails, all originals stay and our own new
/// copies are removed again. Repeatable: a part whose original is already gone and whose copy is
/// complete is skipped; a copy from an interrupted attempt (same size) counts.
fn copy_then_delete_originals(
    lib: &Path,
    job_id: &str,
    parts: &[(PathBuf, PathBuf, u64)],
    now: i64,
) -> Result<(), String> {
    let mut created: Vec<&Path> = Vec::new();
    let undo = |created: &[&Path]| {
        for c in created {
            // Only our own, just-written copy.
            let _ = fs::remove_file(extended(c));
        }
    };
    let mut todo: Vec<(&Path, &Path, u64)> = Vec::new();
    for (from, to, size) in parts {
        if !exists(from) {
            if plain_file_of_size(to, *size) {
                continue;
            }
            return Err(tr(
                "place.drop_source_missing",
                &[("name", &file_name_of(from))],
            ));
        }
        todo.push((from, to, *size));
    }
    for &(from, to, size) in &todo {
        if !plain_file_of_size(from, size) {
            undo(&created);
            return Err(tr(
                "place.drop_source_unsafe",
                &[("name", &file_name_of(from))],
            ));
        }
        if exists(to) {
            if plain_file_of_size(to, size) {
                continue;
            }
            undo(&created);
            return Err(tr(
                "place.drop_verify_failed",
                &[("name", &file_name_of(to))],
            ));
        }
        match copy_new_file(from, to) {
            Ok(()) => created.push(to),
            Err(e) => {
                undo(&created);
                return Err(tr("place.drop_copy_failed", &[("error", &e.to_string())]));
            }
        }
    }
    for &(from, to, size) in &todo {
        if !plain_file_of_size(to, size) || !plain_file_of_size(from, size) {
            undo(&created);
            return Err(tr(
                "place.drop_verify_failed",
                &[("name", &file_name_of(to))],
            ));
        }
    }
    if todo.is_empty() {
        return Ok(());
    }
    let mut log = match open_log(lib) {
        Ok(l) => l,
        Err(e) => {
            undo(&created);
            return Err(tr(
                "place.drop_journal_failed",
                &[("error", &e.to_string())],
            ));
        }
    };
    for &(from, _, size) in &todo {
        let line = |step, error| OriginalLine {
            at: now,
            id: job_id,
            file: from.to_string_lossy().into_owned(),
            size,
            mode: "dropped-original",
            version: None,
            step,
            error,
        };
        if let Err(e) = log.append_value(&line("intent", None)) {
            return Err(tr(
                "place.drop_journal_failed",
                &[("error", &e.to_string())],
            ));
        }
        match fs::remove_file(extended(from)) {
            Ok(()) => {
                let _ = log.append_value(&line("done", None));
            }
            Err(e) => {
                let _ = log.append_value(&line("failed", Some(e.to_string())));
                return Err(tr(
                    "place.drop_delete_failed",
                    &[("name", &file_name_of(from)), ("error", &e.to_string())],
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Execution

/// Moves `path` to `bak` (or `bak.1`, `bak.2`, ...); never overwrites.
fn move_aside(path: &Path, bak: &Path) -> io::Result<PathBuf> {
    let base = bak
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut dest = bak.to_path_buf();
    let mut n = 0;
    while exists(&dest) {
        n += 1;
        dest = bak.with_file_name(format!("{base}.{n}"));
    }
    safe_rename(path, &dest)?;
    Ok(dest)
}

/// Never writes a manifest over another game's game.json or over a broken file.
/// If the file (same id) has changed since the plan (not equal to one of `accept`), it
/// is first kept as `.bak` next to the journal and a warning is raised (phase 2 rule).
fn perform_manifest(
    path: &Path,
    json: &str,
    accept: &[&str],
    bak: &Path,
    warnings: &mut Vec<String>,
) -> io::Result<()> {
    match fs::read_to_string(extended(path)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(t) if t == json => return Ok(()),
        Ok(t) => {
            let old: GameManifest = serde_json::from_str(&t).map_err(|e| {
                io::Error::other(tr("place.manifest_broken", &[("error", &e.to_string())]))
            })?;
            let new: GameManifest = serde_json::from_str(json).map_err(io::Error::other)?;
            if old.id != new.id {
                return Err(io::Error::other(tr("place.manifest_other_game", &[])));
            }
            if !accept.contains(&t.as_str()) {
                let dest = move_aside(path, bak)?;
                warnings.push(tr(
                    "place.changed_during_import",
                    &[
                        ("path", &path.display().to_string()),
                        ("copy", &dest.display().to_string()),
                    ],
                ));
            }
        }
    }
    write_atomic(path, json)
}

const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const COMMIT_TRIES: u32 = 5;
const COMMIT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// Runs `f` and, on "access denied" or "sharing violation" (virus scanner, indexer,
/// an Explorer window), retries `tries - 1` more times after a short pause. Any other error immediately.
fn retry_busy(
    tries: u32,
    delay: std::time::Duration,
    mut f: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match f() {
            Err(e)
                if attempt < tries
                    && matches!(
                        e.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
            {
                attempt += 1;
                std::thread::sleep(delay);
            }
            other => return other,
        }
    }
}

fn perform(
    action: &Action,
    is_commit: bool,
    accept: &[&str],
    bak: &Path,
    warnings: &mut Vec<String>,
) -> io::Result<()> {
    match action {
        Action::MkDir { path } => fs::create_dir(extended(path)),
        // The commit point retries briefly; the journal only sees the final outcome.
        Action::Move { from, to } if is_commit => {
            retry_busy(COMMIT_TRIES, COMMIT_RETRY_DELAY, || safe_rename(from, to))
        }
        Action::Move { from, to } => safe_rename(from, to),
        Action::WriteManifest { path, json } => perform_manifest(path, json, accept, bak, warnings),
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook: panic right before the commit point (intent is already in the journal).
    pub(crate) static PANIC_AT_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Default)]
struct Driven {
    crashed: bool,
    /// (seq, message) of the first failed action before the archive step.
    item_failure: Option<(usize, String)>,
    archive_failures: Vec<String>,
    warnings: Vec<String>,
}

fn describe(a: &Action) -> String {
    match a {
        Action::MkDir { path } => tr("place.mkdir", &[("path", &path.display().to_string())]),
        Action::Move { from, to } => format!("{} → {}", from.display(), to.display()),
        Action::WriteManifest { path, .. } => tr(
            "place.write_manifest",
            &[("path", &path.display().to_string())],
        ),
    }
}

/// Runs the plan's actions; for a resume, `run` gives the existing journal state.
/// Stops at the first failed action before the archive step (after that the archive is not
/// moved either); failed archive actions do not stop the rest.
fn drive(
    j: &mut Journal,
    plan: &PlanFile,
    run: Option<&RunState>,
    crash: Option<CrashPoint>,
) -> io::Result<Driven> {
    let mut d = Driven::default();
    for (seq, action) in plan.actions.iter().enumerate() {
        if d.item_failure.is_some() {
            break;
        }
        let in_archive = seq >= plan.archive_start;
        let is_commit = seq == plan.commit_seq;
        let entry: Option<&RunEntry> = run.and_then(|r| r.entries.iter().find(|e| e.seq == seq));
        let fail = |d: &mut Driven, msg: String| {
            let msg = format!("{}: {msg}", describe(action));
            if in_archive {
                d.archive_failures.push(msg);
            } else {
                d.item_failure = Some((seq, msg));
            }
        };
        match entry.map(|e| &e.state) {
            Some(EntryState::Done { .. }) => {
                continue;
            }
            Some(EntryState::Failed(m)) => {
                fail(&mut d, m.clone());
                continue;
            }
            Some(EntryState::Pending) | None => {}
            Some(_) => {
                fail(&mut d, tr("place.unexpected_state", &[]));
                continue;
            }
        }
        let have_intent = entry.is_some();
        if let Some(e) = entry {
            match reconcile_pending(e) {
                Outcome::Done => {
                    j.append(&Record::Done {
                        seq,
                        noop: matches!(action, Action::MkDir { .. }),
                    })?;
                    continue;
                }
                Outcome::Fail(m) => {
                    j.append(&Record::Failed {
                        seq,
                        error: m.clone(),
                    })?;
                    fail(&mut d, m);
                    continue;
                }
                Outcome::Redo => {}
            }
        }
        if !have_intent {
            if is_commit && crash == Some(CrashPoint::BeforeCommit) {
                d.crashed = true;
                return Ok(d);
            }
            let previous = match action {
                Action::WriteManifest { path, .. } => fs::read_to_string(extended(path)).ok(),
                _ => None,
            };
            j.append(&Record::Intent {
                seq,
                action: action.clone(),
                previous,
            })?;
        }
        let noop = matches!(action, Action::MkDir { path } if is_dir(path));
        let r = if noop {
            Ok(())
        } else {
            // Allowed contents of game.json: those of the plan and our own earlier writes.
            let mut accept: Vec<&str> = Vec::new();
            if let Action::WriteManifest { path, .. } = action {
                accept.extend(
                    plan.bases
                        .iter()
                        .filter(|(p, _)| p == path)
                        .filter_map(|(_, t)| t.as_deref()),
                );
                accept.extend(plan.actions[..seq].iter().filter_map(|a| match a {
                    Action::WriteManifest { path: p, json } if p == path => Some(json.as_str()),
                    _ => None,
                }));
            }
            let stem = j
                .path()
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let bak = j
                .path()
                .with_file_name(format!("{stem}.{seq}.game.json.bak"));
            #[cfg(test)]
            if is_commit && PANIC_AT_COMMIT.with(|c| c.replace(false)) {
                panic!("opzettelijke testpanic bij het commit-punt");
            }
            perform(action, is_commit, &accept, &bak, &mut d.warnings)
        };
        if r.is_ok() && is_commit && crash == Some(CrashPoint::AfterCommit) {
            d.crashed = true;
            return Ok(d);
        }
        match r {
            Ok(()) => {
                j.append(&Record::Done { seq, noop })?;
            }
            Err(e) => {
                j.append(&Record::Failed {
                    seq,
                    error: e.to_string(),
                })?;
                fail(&mut d, e.to_string());
            }
        }
    }
    Ok(d)
}

fn commit_done(run: &RunState, seq: usize) -> bool {
    run.entries
        .iter()
        .find(|e| e.seq == seq)
        .is_some_and(|e| match &e.state {
            EntryState::Done { .. } => true,
            EntryState::Pending => matches!(reconcile_pending(e), Outcome::Done),
            _ => false,
        })
}

/// Rolls back one item's actions before its commit point: first a restored
/// replaced-move, then own empty folders (never `remove_dir_all`; a non-empty folder stays
/// in place with a warning).
fn rollback_segment(plan: &PlanFile, run: &RunState, seg: Segment, warnings: &mut Vec<String>) {
    let range = seg.start..seg.commit.min(plan.actions.len());
    for seq in range.clone().rev() {
        if let Action::Move { from, to } = &plan.actions[seq]
            && exists(to)
            && !exists(from)
            && let Err(e) = safe_rename(to, from)
        {
            warnings.push(tr(
                "place.restore_failed",
                &[
                    ("from", &to.display().to_string()),
                    ("to", &from.display().to_string()),
                    ("error", &e.to_string()),
                ],
            ));
        }
    }
    for seq in range.rev() {
        let Action::MkDir { path } = &plan.actions[seq] else {
            continue;
        };
        let created = run.entries.iter().any(|e| {
            e.seq == seq
                && matches!(
                    e.state,
                    EntryState::Done { noop: false } | EntryState::Pending
                )
        });
        if !created {
            continue;
        }
        match fs::remove_dir(extended(path)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => warnings.push(tr(
                "place.dir_left",
                &[
                    ("path", &path.display().to_string()),
                    ("error", &e.to_string()),
                ],
            )),
        }
    }
}

/// Rolls back every item whose commit point was not reached. Returns the warnings.
fn rollback_uncommitted(plan: &PlanFile, run: &RunState) -> Vec<String> {
    let mut warnings = Vec::new();
    for seg in plan.segments.iter().rev() {
        if !commit_done(run, seg.commit) {
            rollback_segment(plan, run, *seg, &mut warnings);
        }
    }
    warnings
}

fn rotate_old_journal(lib: &Path, id: &str) -> io::Result<()> {
    let (jp, pp) = (journal_path(lib, id), plan_path(lib, id));
    if !exists(&jp) && !exists(&pp) {
        return Ok(());
    }
    let dir = import_journal_dir(lib);
    let n = (1u32..)
        .find(|n| {
            !exists(&dir.join(format!("{id}.{n}.jsonl")))
                && !exists(&dir.join(format!("{id}.{n}.plan.json")))
        })
        .expect("oneindige reeks");
    if exists(&jp) {
        safe_rename(&jp, &dir.join(format!("{id}.{n}.jsonl")))?;
    }
    if exists(&pp) {
        safe_rename(&pp, &dir.join(format!("{id}.{n}.plan.json")))?;
    }
    Ok(())
}

fn io_stop(e: io::Error, committed: bool) -> Stop {
    Stop::Attn {
        reason: place_failed(tr("place.journal", &[("error", &e.to_string())])),
        committed,
    }
}

fn place_inner(
    job: &ImportJob,
    prepared: &Prepared,
    env: &Env,
    crash: Option<CrashPoint>,
) -> Result<Placed, Stop> {
    let lib = env.lib;
    if !valid_job_id(&job.id) {
        return Err(attn(AttentionReason::Failed {
            detail: tr("pipe.invalid_import_id", &[]),
        }));
    }
    if !is_dir(&lib.join("common")) {
        return Err(attn(AttentionReason::Failed {
            detail: tr("pipe.not_organized", &[]),
        }));
    }
    if prepared.items.is_empty() {
        return Err(attn(place_failed(tr("place.nothing_to_place", &[]))));
    }
    for item in &prepared.items {
        if !exists(&item.found.unit) {
            return Err(attn(place_failed(tr(
                "place.unpacked_missing",
                &[("path", &item.found.unit.display().to_string())],
            ))));
        }
    }
    // a. Take saves along, everything in staging and before the commit point. Any error = attention needed.
    let mut reports = Vec::new();
    for item in &prepared.items {
        let rep = match &item.saves_from {
            Some((old_root, old_engine)) => Some(
                copy_saves(old_root, *old_engine, &item.found.root, item.found.engine).map_err(
                    |e| {
                        attn(place_failed(tr(
                            "place.saves_copy_failed",
                            &[("error", &e.to_string())],
                        )))
                    },
                )?,
            ),
            None => None,
        };
        reports.push(rep);
    }
    let plan = build_plan(job, prepared, env, &reports).map_err(attn)?;

    let jdir = import_journal_dir(lib);
    fs::create_dir_all(extended(&jdir)).map_err(|e| io_stop(e, false))?;
    rotate_old_journal(lib, &job.id).map_err(|e| io_stop(e, false))?;
    let mut j = Journal::create(&jdir, &job.id).map_err(|e| io_stop(e, false))?;
    let json = serde_json::to_string(&plan).map_err(|e| io_stop(io::Error::other(e), false))?;
    write_atomic(&plan_path(lib, &job.id), &json).map_err(|e| io_stop(e, false))?;
    j.append(&Record::Begin {
        run_id: job.id.clone(),
        source: prepared.staging.clone(),
        target: lib.to_path_buf(),
        started_at: env.now,
        total: plan.actions.len(),
    })
    .map_err(|e| io_stop(e, false))?;

    let d = drive(&mut j, &plan, None, crash).map_err(|e| io_stop(e, true))?;
    if d.crashed {
        return Err(Stop::Crash);
    }
    if let Some((_, msg)) = d.item_failure {
        let mut detail = msg;
        let mut committed = false;
        match load_run(&journal_path(lib, &job.id)) {
            Ok(run) => {
                let w = rollback_uncommitted(&plan, &run);
                if !w.is_empty() {
                    detail.push_str(&format!(" ({})", w.join("; ")));
                }
                committed = plan.segments.iter().any(|s| commit_done(&run, s.commit));
            }
            Err(e) => detail.push_str(&tr("place.rollback_failed", &[("error", &e.to_string())])),
        }
        if committed {
            detail.push_str(" (gedeeltelijk geplaatst)");
        }
        let _ = j.append(&Record::End {
            finished_at: env.now,
        });
        return Err(Stop::Attn {
            reason: place_failed(detail),
            committed,
        });
    }
    j.append(&Record::End {
        finished_at: env.now,
    })
    .map_err(|e| io_stop(e, true))?;
    let mut result = plan.result.clone();
    result.warnings.extend(d.warnings.clone());
    let mut archive_failures = d.archive_failures.clone();
    if archive_failures.is_empty()
        && let Err(e) = copy_then_delete_originals(lib, &job.id, &plan.external_copies, env.now)
    {
        archive_failures.push(e);
    }
    let mut archive_failed = None;
    if !archive_failures.is_empty() {
        result.archived_to = None;
        archive_failed = Some(archive_failures.join("; "));
    }
    if let Err(e) = remove_staging(lib, &job.id) {
        result.warnings.push(tr(
            "place.staging_not_cleaned",
            &[("error", &e.to_string())],
        ));
    }
    Ok(Placed {
        result,
        archive_failed,
    })
}

/// Places all items. If the archive move fails the game is placed, but
/// `Err(ArchiveMoveFailed)` comes back here (the result is then only in `place_job`).
pub fn place(
    job: &ImportJob,
    prepared: &Prepared,
    env: &Env,
) -> Result<ImportResult, AttentionReason> {
    match place_inner(job, prepared, env, None) {
        Ok(p) => match p.archive_failed {
            None => Ok(p.result),
            Some(detail) => Err(AttentionReason::ArchiveMoveFailed { detail }),
        },
        Err(Stop::Attn { reason, .. }) => Err(reason),
        Err(Stop::Crash) => Err(AttentionReason::Failed {
            detail: tr("place.unexpected_crash", &[]),
        }),
    }
}

fn finish_done(job: &mut ImportJob, result: ImportResult, now: i64) {
    job.state = JobState::Done;
    job.progress = None;
    job.attention = None;
    job.staging_kept = false;
    job.result = Some(result);
    job.updated_at = now;
}

fn finish_attention(job: &mut ImportJob, reason: AttentionReason, now: i64) {
    job.state = JobState::Attention;
    job.progress = None;
    job.attention = Some(reason);
    job.updated_at = now;
}

/// Like `place`, but also sets the outcome on the job (Done, or Attention with — on a failed
/// archive move — the valid result). This is what the worker calls.
pub fn place_job(job: &mut ImportJob, prepared: &Prepared, env: &Env) {
    apply_placed(job, place_inner(job, prepared, env, None), env.now);
}

fn apply_placed(job: &mut ImportJob, r: Result<Placed, Stop>, now: i64) {
    match r {
        Ok(p) => match p.archive_failed {
            None => finish_done(job, p.result, now),
            Some(detail) => {
                job.result = Some(p.result);
                job.staging_kept = false;
                finish_attention(job, AttentionReason::ArchiveMoveFailed { detail }, now);
            }
        },
        Err(Stop::Attn { reason, committed }) => {
            // After a partial placement staging is no longer complete: extract again.
            // Even before the commit point staging is polluted (copied saves): extract again.
            let _ = committed;
            job.staging_kept = false;
            finish_attention(job, reason, now);
        }
        Err(Stop::Crash) => {}
    }
}

#[cfg(test)]
pub(crate) fn place_crashing(
    job: &mut ImportJob,
    prepared: &Prepared,
    env: &Env,
    at: CrashPoint,
) -> bool {
    match place_inner(job, prepared, env, Some(at)) {
        Err(Stop::Crash) => true,
        other => {
            apply_placed(job, other, env.now);
            false
        }
    }
}

/// Should the worker on `Retry` repeat only the archive step (the game is already in the library)?
pub fn needs_archive_retry(job: &ImportJob) -> bool {
    (!job.external || job.move_after)
        && job
            .result
            .as_ref()
            .is_some_and(|r| !r.placed.is_empty() && r.archived_to.is_none())
}

/// Step g again: the parts to exactly the target names from the original plan (those are
/// already recorded in game.json). Never moves over anything; parts already moved count.
pub fn retry_archive_move(lib: &Path, job: &mut ImportJob, now: i64) {
    let plan: PlanFile = match fs::read_to_string(extended(&plan_path(lib, &job.id)))
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(p) => p,
        Err(e) => {
            let reason = AttentionReason::ArchiveMoveFailed {
                detail: tr("place.plan_unreadable", &[("error", &e.to_string())]),
            };
            finish_attention(job, reason, now);
            return;
        }
    };
    let fail = |job: &mut ImportJob, detail: String| {
        finish_attention(job, AttentionReason::ArchiveMoveFailed { detail }, now);
    };
    // Every step gets an Intent before the action, in this job's existing journal.
    let mut next_seq = match load_run(&journal_path(lib, &job.id)) {
        Ok(run) => run.entries.iter().map(|e| e.seq + 1).max().unwrap_or(0),
        Err(e) => {
            return fail(
                job,
                tr("place.journal_unreadable", &[("error", &e.to_string())]),
            );
        }
    };
    let mut j = match Journal::open_append(&journal_path(lib, &job.id)) {
        Ok(j) => j,
        Err(e) => {
            return fail(
                job,
                tr("place.journal_open_failed", &[("error", &e.to_string())]),
            );
        }
    };
    let mut errors = Vec::new();
    for a in &plan.actions[plan.archive_start.min(plan.actions.len())..] {
        let todo = match a {
            Action::MkDir { path } => !is_dir(path),
            Action::Move { from, to } => !(exists(to) && !exists(from)),
            Action::WriteManifest { .. } => false,
        };
        if !todo {
            continue;
        }
        let seq = next_seq;
        next_seq += 1;
        let logged = j.append(&Record::Intent {
            seq,
            action: a.clone(),
            previous: None,
        });
        if let Err(e) = logged {
            errors.push(format!("journaal: {e}"));
            break;
        }
        let r = match a {
            Action::MkDir { path } => fs::create_dir_all(extended(path)),
            Action::Move { from, to } => safe_rename(from, to),
            Action::WriteManifest { .. } => Ok(()),
        };
        let rec = match &r {
            Ok(()) => Record::Done { seq, noop: false },
            Err(e) => Record::Failed {
                seq,
                error: e.to_string(),
            },
        };
        if let Err(e) = j.append(&rec) {
            errors.push(format!("journaal: {e}"));
            break;
        }
        if let Err(e) = r {
            errors.push(format!("{}: {e}", describe(a)));
        }
    }
    if errors.is_empty()
        && let Err(e) = copy_then_delete_originals(lib, &job.id, &plan.external_copies, now)
    {
        errors.push(e);
    }
    if errors.is_empty() {
        let archived_to = plan.result.archived_to.clone();
        let mut result = job.result.take().unwrap_or(plan.result);
        result.archived_to = archived_to;
        finish_done(job, result, now);
    } else {
        finish_attention(
            job,
            AttentionReason::ArchiveMoveFailed {
                detail: errors.join("; "),
            },
            now,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Recovery

/// For jobs that are still `Placing` at startup: back to `Waiting` (never started or
/// rolled back, `decision` stays) or forward to `Done`. A damaged journal gives `Err`
/// (never guess); the caller turns it into `Attention(Failed)`.
pub fn recover_placing(lib: &Path, job: &mut ImportJob, now: i64) -> Result<(), String> {
    if job.state != JobState::Placing {
        return Ok(());
    }
    if !valid_job_id(&job.id) {
        return Err(tr("pipe.invalid_import_id", &[]));
    }
    let jp = journal_path(lib, &job.id);
    let bad = || {
        tr(
            "place.journal_damaged",
            &[("path", &jp.display().to_string())],
        )
    };
    let (recs, corrupt) = match read_jsonl::<Record>(&jp) {
        Ok(x) => x,
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Vec::new(), 0),
        Err(_) => return Err(bad()),
    };
    if corrupt > 0 {
        return Err(bad());
    }
    let back_to_waiting = |job: &mut ImportJob| {
        job.state = JobState::Waiting;
        job.progress = None;
        job.attention = None;
        job.staging_kept = false;
        job.updated_at = now;
    };
    if recs.is_empty() {
        // Never started: only staging can exist.
        remove_staging(lib, &job.id)
            .map_err(|e| tr("place.staging_not_cleaned", &[("error", &e.to_string())]))?;
        back_to_waiting(job);
        return Ok(());
    }
    let run = replay(&recs).map_err(|_| bad())?;
    if run.unreadable
        || !run.orphan_records.is_empty()
        || !run.conflicting_intents.is_empty()
        || run.undo_started
        || run.undo_ended
    {
        return Err(bad());
    }
    let plan: PlanFile = fs::read_to_string(extended(&plan_path(lib, &job.id)))
        .map_err(|_| bad())
        .and_then(|t| serde_json::from_str(&t).map_err(|_| bad()))?;
    if run.total != plan.actions.len()
        || run
            .entries
            .iter()
            .any(|e| plan.actions.get(e.seq) != Some(&e.action))
    {
        return Err(bad());
    }
    let first_commit_done = commit_done(&run, plan.commit_seq);
    let mut j = Journal::open_append(&jp).map_err(|e| e.to_string())?;
    if !first_commit_done {
        // Back to "never started".
        let w = rollback_uncommitted(&plan, &run);
        if !run.ended {
            j.append(&Record::End { finished_at: now })
                .map_err(|e| e.to_string())?;
        }
        remove_staging(lib, &job.id)
            .map_err(|e| tr("place.staging_not_cleaned", &[("error", &e.to_string())]))?;
        back_to_waiting(job);
        let _ = w; // non-empty folders stay in place; the next scan report shows them
        return Ok(());
    }
    // Forward: finish everything that is still open.
    let d = drive(&mut j, &plan, Some(&run), None).map_err(|e| e.to_string())?;
    if !run.ended {
        j.append(&Record::End { finished_at: now })
            .map_err(|e| e.to_string())?;
    }
    if let Some((_, msg)) = d.item_failure {
        // Roll back the failed item (and any following); earlier items stay in place.
        let mut detail = msg;
        if let Ok(after) = load_run(&jp) {
            let w = rollback_uncommitted(&plan, &after);
            if !w.is_empty() {
                detail.push_str(&format!(" ({})", w.join("; ")));
            }
        }
        job.staging_kept = false;
        finish_attention(
            job,
            place_failed(tr("place.partially_placed", &[("detail", &detail)])),
            now,
        );
        return Ok(());
    }
    let mut result = plan.result.clone();
    result.warnings.extend(d.warnings.clone());
    let mut archive_failures = d.archive_failures.clone();
    if archive_failures.is_empty()
        && let Err(e) = copy_then_delete_originals(lib, &job.id, &plan.external_copies, now)
    {
        archive_failures.push(e);
    }
    let archive_failed = (!archive_failures.is_empty()).then(|| archive_failures.join("; "));
    if archive_failed.is_some() {
        result.archived_to = None;
    }
    if let Err(e) = remove_staging(lib, &job.id) {
        result.warnings.push(tr(
            "place.staging_not_cleaned",
            &[("error", &e.to_string())],
        ));
    }
    apply_placed(
        job,
        Ok(Placed {
            result,
            archive_failed,
        }),
        now,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::pipeline::testkit::*;
    use crate::import::pipeline::{PrepareOutcome, Prepared};
    use crate::import::queue::{Queue, UserAction, recover_transient};

    fn ready(lab: &Lab, job: &mut ImportJob) -> Prepared {
        match lab.prep(job, None, 1 << 40) {
            PrepareOutcome::Ready(p) => p,
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn place_never_overwrites_existing_version() {
        let lab = lab();
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        let p = ready(&lab, &mut job);
        let target = lab.lib.join("common/TameIt2/0.13.0.239");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("x.txt"), "mijn").unwrap();
        job.state = JobState::Placing;
        let r = lab.with_env(1 << 40, |env| place(&job, &p, env));
        assert!(
            matches!(r, Err(AttentionReason::PlaceFailed { .. })),
            "{r:?}"
        );
        assert_eq!(fs::read_to_string(target.join("x.txt")).unwrap(), "mijn");
        assert_eq!(names(&target), vec!["x.txt".to_string()]);
        assert!(p.items[0].found.unit.join("TameIt2.exe").exists());
        assert!(lab.inbox("TameIt2-prod-PC-0.13.0.239.7z").exists());
        assert_eq!(lab.manifest("TameIt2").versions.len(), 1);
    }

    #[test]
    fn commit_move_retries_on_busy_errors_only() {
        use std::cell::Cell;
        let tries = Cell::new(0);
        let busy = |code: i32| move || Err::<(), _>(io::Error::from_raw_os_error(code));
        let fast = std::time::Duration::from_millis(1);
        // Twice "in use", then success.
        let r = retry_busy(5, fast, || {
            tries.set(tries.get() + 1);
            if tries.get() < 3 {
                busy(ERROR_SHARING_VIOLATION)()
            } else {
                Ok(())
            }
        });
        assert!(r.is_ok());
        assert_eq!(tries.get(), 3);
        // If it keeps failing: exactly 5 attempts, then the error.
        tries.set(0);
        let r = retry_busy(5, fast, || {
            tries.set(tries.get() + 1);
            busy(ERROR_ACCESS_DENIED)()
        });
        assert_eq!(r.unwrap_err().raw_os_error(), Some(ERROR_ACCESS_DENIED));
        assert_eq!(tries.get(), 5);
        // Other errors (e.g. already exists) are not retried.
        tries.set(0);
        let r = retry_busy(5, fast, || {
            tries.set(tries.get() + 1);
            Err(io::Error::from(io::ErrorKind::AlreadyExists))
        });
        assert!(r.is_err());
        assert_eq!(tries.get(), 1);
    }

    fn restart(lab: &Lab, job: &mut ImportJob) {
        let mut q = Queue {
            schema: 1,
            jobs: vec![job.clone()],
        };
        recover_transient(&lab.lib, &mut q, 200);
        *job = q.jobs.remove(0);
        recover_placing(&lab.lib, job, 200).unwrap();
    }

    fn crash(lab: &Lab, job: &mut ImportJob, p: &Prepared, at: CrashPoint) {
        job.state = JobState::Placing;
        assert!(lab.with_env(1 << 40, |env| place_crashing(job, p, env, at)));
    }

    #[test]
    fn recover_before_commit_rolls_back() {
        let lab = lab();
        lab.put_archive("satani_kasumi_cant_live_without_you-v1.12.zip");
        let mut job = lab.job("satani_kasumi_cant_live_without_you-v1.12.zip");
        let p = ready(&lab, &mut job);
        crash(&lab, &mut job, &p, CrashPoint::BeforeCommit);
        let game = lab.lib.join("common/Satani Kasumi cant Live Without You");
        assert!(game.is_dir());
        restart(&lab, &mut job);
        assert!(!game.exists());
        assert!(!lab.staging(&job).exists());
        assert_eq!(job.state, JobState::Waiting);
        assert!(
            lab.inbox("satani_kasumi_cant_live_without_you-v1.12.zip")
                .exists()
        );
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(game.join("1.12/Game.exe").exists());
    }

    #[test]
    fn legacy_attachments_dir_is_renamed_on_import() {
        let lab = lab();
        let g = lab.lib.join("common/Gladiator Who Fucks");
        fs::create_dir_all(g.join("_bijlagen")).unwrap();
        fs::write(g.join("_bijlagen/old.txt"), "oud").unwrap();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(g.join("_attachments/README.txt").exists());
        assert!(g.join("_attachments/old.txt").exists());
        assert!(!g.join("_bijlagen").exists());
    }

    fn mk_junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn junctioned_legacy_attachments_dir_is_not_moved_or_written() {
        let lab = lab();
        let out = tempfile::tempdir().unwrap();
        fs::write(out.path().join("keep.txt"), "x").unwrap();
        let g = lab.lib.join("common/Gladiator Who Fucks");
        fs::create_dir_all(&g).unwrap();
        assert!(mk_junction(&g.join("_bijlagen"), out.path()), "mklink /J");
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(g.join("_attachments/README.txt").exists());
        let names: Vec<_> = fs::read_dir(out.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["keep.txt"]);
        // The link itself is still a link to the outside, not moved.
        assert!(fs::symlink_metadata(g.join("_bijlagen")).is_ok());
    }

    #[test]
    fn junctioned_attachments_dir_refuses_import() {
        let lab = lab();
        let out = tempfile::tempdir().unwrap();
        let g = lab.lib.join("common/Gladiator Who Fucks");
        fs::create_dir_all(&g).unwrap();
        assert!(
            mk_junction(&g.join("_attachments"), out.path()),
            "mklink /J"
        );
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        lab.run(&mut job, None, 1 << 40);
        assert_ne!(job.state, JobState::Done);
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }

    #[test]
    fn recover_after_commit_rolls_forward() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let p = ready(&lab, &mut job);
        crash(&lab, &mut job, &p, CrashPoint::AfterCommit);
        let g = lab.lib.join("common/Gladiator Who Fucks");
        assert!(g.join("0.9").is_dir());
        restart(&lab, &mut job);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(
            lab.manifest("Gladiator Who Fucks")
                .versions
                .iter()
                .any(|v| v.folder == "0.9")
        );
        assert!(g.join("_attachments/README.txt").exists());
        assert!(
            lab.lib
                .join("archive/2026-12-01/Gladiator Who Fucks v0.9.rar")
                .exists()
        );
        assert!(!lab.staging(&job).exists());
        let done = job.clone();
        recover_placing(&lab.lib, &mut job, 300).unwrap();
        assert_eq!(job, done);
    }

    #[test]
    fn recover_replace_restores_old_version() {
        let lab = lab();
        let mut first = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut first, None, 1 << 40);
        lab.put_archive("TameIt2-prod-PC-0.13.0.239.7z");
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut job, None, 1 << 40);
        lab.act(&mut job, UserAction::Replace);
        let p = ready(&lab, &mut job);
        let old = snap(&lab.lib.join("common/TameIt2"));
        crash(&lab, &mut job, &p, CrashPoint::BeforeCommit);
        assert!(!lab.lib.join("common/TameIt2/0.13.0.239").exists());
        restart(&lab, &mut job);
        assert_eq!(snap(&lab.lib.join("common/TameIt2")), old);
        assert!(!lab.lib.join("archive/2026-12-01/_replaced").exists());
        assert_eq!(job.state, JobState::Waiting);
    }

    #[test]
    fn replace_carries_playtime() {
        let lab = lab();
        let mut first = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut first, None, 1 << 40);
        assert_eq!(first.state, JobState::Done, "{:?}", first.attention);
        let gdir = lab.lib.join("common/TameIt2");
        let mut m = lab.manifest("TameIt2");
        m.playtime_secs = 700;
        m.last_played = Some(40);
        let i = m
            .versions
            .iter()
            .position(|v| v.folder == "0.13.0.239")
            .unwrap();
        m.versions[i].playtime_secs = 600;
        m.versions[i].last_played = Some(50);
        fs::write(gdir.join(MANIFEST_FILE), to_json(&m)).unwrap();
        lab.put_archive("TameIt2-prod-PC-0.13.0.239.7z");
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut job, None, 1 << 40);
        lab.act(&mut job, UserAction::Replace);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let m = lab.manifest("TameIt2");
        let n = m.versions.len();
        let v = m
            .versions
            .iter()
            .find(|v| v.folder == "0.13.0.239")
            .unwrap();
        assert_eq!(v.playtime_secs, 600);
        assert_eq!(v.last_played, Some(50));
        assert_eq!(m.playtime_secs, 700);
        // GameSummary.last_played is the maximum of game and versions.
        let mut lib = crate::library::Library::open(&lab.lib, "PC-T").unwrap();
        lib.rescan().unwrap();
        let g = lib
            .games()
            .unwrap()
            .into_iter()
            .find(|g| g.title == "TameIt2")
            .unwrap();
        assert_eq!(g.versions.len(), n);
        assert_eq!(g.last_played, Some(50));
        assert_eq!(g.playtime_secs, 700);
        let gv = g.versions.iter().find(|v| v.playtime_secs == 600);
        assert!(gv.is_some());
    }

    #[test]
    fn placed_game_reports_previous_version() {
        let lab = lab();
        // Existing game: the newest local folder before the import.
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let p = &job.result.as_ref().unwrap().placed[0];
        assert!(!p.new_game);
        assert_eq!(p.version_folder, "0.9");
        assert_eq!(
            p.previous_version.as_deref(),
            Some("Gladiator_Who_Fucks-pc")
        );
        // New game: no previous version.
        lab.put_archive("satani_kasumi_cant_live_without_you-v1.12.zip");
        let mut j2 = lab.job("satani_kasumi_cant_live_without_you-v1.12.zip");
        lab.run(&mut j2, None, 1 << 40);
        let p2 = &j2.result.as_ref().unwrap().placed[0];
        assert!(p2.new_game);
        assert_eq!(p2.previous_version, None);
    }

    #[test]
    fn import_resets_source_baselines() {
        let lab = lab();
        let mut first = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut first, None, 1 << 40);
        assert_eq!(first.state, JobState::Done, "{:?}", first.attention);
        let gdir = lab.lib.join("common/TameIt2");
        let mut m = lab.manifest("TameIt2");
        m.sources.push(crate::manifest::SourceLink {
            site: "f95".into(),
            url: "https://f95zone.to/threads/1/".into(),
            fetched_at: None,
            version: Some("v9".into()),
            baseline_version: Some("v1".into()),
        });
        fs::write(gdir.join(MANIFEST_FILE), to_json(&m)).unwrap();
        lab.put_archive("TameIt2-prod-PC-0.13.0.239.7z");
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut job, None, 1 << 40);
        lab.act(&mut job, UserAction::Replace);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let m = lab.manifest("TameIt2");
        assert_eq!(m.sources[0].baseline_version.as_deref(), Some("v9"));
    }

    #[test]
    fn corrupt_journal_is_never_guessed() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let p = ready(&lab, &mut job);
        crash(&lab, &mut job, &p, CrashPoint::AfterCommit);
        let jp = journal_path(&lab.lib, &job.id);
        let mut t = fs::read_to_string(&jp).unwrap();
        t.push_str("{kapot\n");
        fs::write(&jp, t).unwrap();
        let e = recover_placing(&lab.lib, &mut job, 1).unwrap_err();
        assert!(e.contains("Importjournaal beschadigd"), "{e}");
        assert_eq!(job.state, JobState::Placing);
        assert!(lab.staging(&job).exists());
    }

    #[test]
    fn archive_name_collision_gets_suffix() {
        let lab = lab();
        let dir = lab.lib.join("archive/2026-12-01");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Gladiator Who Fucks v0.9.rar"), "bestaand").unwrap();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(dir.join("Gladiator Who Fucks v0.9 (2).rar").exists());
        assert_eq!(
            fs::read_to_string(dir.join("Gladiator Who Fucks v0.9.rar")).unwrap(),
            "bestaand"
        );
        let m = lab.manifest("Gladiator Who Fucks");
        let v = m.versions.iter().find(|v| v.folder == "0.9").unwrap();
        assert_eq!(
            v.source_archive.as_deref(),
            Some("archive\\2026-12-01\\Gladiator Who Fucks v0.9 (2).rar")
        );
    }

    #[test]
    fn archive_move_failure_is_attention() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let p = ready(&lab, &mut job);
        fs::remove_file(lab.inbox("Gladiator Who Fucks v0.9.rar")).unwrap();
        job.state = JobState::Placing;
        lab.with_env(1 << 40, |env| place_job(&mut job, &p, env));
        assert_eq!(job.state, JobState::Attention);
        assert!(matches!(
            job.attention,
            Some(AttentionReason::ArchiveMoveFailed { .. })
        ));
        assert!(job.result.is_some());
        assert!(
            lab.manifest("Gladiator Who Fucks")
                .versions
                .iter()
                .any(|v| v.folder == "0.9")
        );
        assert!(needs_archive_retry(&job));

        let calls = lab.calls().len();
        lab.act(&mut job, UserAction::Retry);
        retry_archive_move(&lab.lib, &mut job, 7);
        assert_eq!(job.state, JobState::Attention);
        lab.put_archive("Gladiator Who Fucks v0.9.rar");
        lab.act(&mut job, UserAction::Retry);
        retry_archive_move(&lab.lib, &mut job, 8);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(
            lab.lib
                .join("archive/2026-12-01/Gladiator Who Fucks v0.9.rar")
                .exists()
        );
        assert_eq!(lab.calls().len(), calls, "retry mag niets uitpakken");
        assert!(job.result.as_ref().unwrap().archived_to.is_some());
    }

    #[test]
    fn later_item_failure_rolls_back_its_replace() {
        use std::os::windows::fs::OpenOptionsExt;
        let lab = lab();
        lab.put_archive("twin pack.zip");
        let mut first = lab.job("twin pack.zip");
        lab.run(&mut first, None, 1 << 40);
        assert_eq!(first.state, JobState::Done, "{:?}", first.attention);
        lab.put_archive("twin pack.zip");
        let mut job = lab.job("twin pack.zip");
        lab.run(&mut job, None, 1 << 40);
        assert!(matches!(
            job.attention,
            Some(AttentionReason::SameVersion { .. })
        ));
        lab.act(&mut job, UserAction::Replace);
        let p = ready(&lab, &mut job);
        assert_eq!(p.items.len(), 2);
        let old_b = snap(&lab.lib.join("common/GameB"));
        // An open file without parts blocks renaming GameB's staging folder.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(p.items[1].found.unit.join("GameB.exe"))
            .unwrap();
        job.state = JobState::Placing;
        lab.with_env(1 << 40, |env| place_job(&mut job, &p, env));
        drop(held);
        assert_eq!(job.state, JobState::Attention);
        assert!(matches!(
            job.attention,
            Some(AttentionReason::PlaceFailed { .. })
        ));
        assert_eq!(snap(&lab.lib.join("common/GameB")), old_b);
        let verv = lab.lib.join("archive/2026-12-01/_replaced");
        assert!(verv.join("GameA/1/GameA.exe").exists());
        assert!(!verv.join("GameB").exists());
        assert!(lab.inbox("twin pack.zip").exists());
        assert!(lab.lib.join("common/GameA/1/GameA.exe").exists());
    }

    #[test]
    fn perform_manifest_moves_changed_file_aside() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("game.json");
        let mk = |tags: &str| {
            format!(
                "{{\"schema\":1,\"id\":\"a\",\"title\":\"T\",\"versions\":[],\"tags\":[{tags}],\"addedAt\":1}}"
            )
        };
        let base = mk("");
        let json = mk("\"n\"");
        fs::write(&path, mk("\"andermans\"")).unwrap();
        let bak = t.path().join("r.0.game.json.bak");
        let mut w = Vec::new();
        perform_manifest(&path, &json, &[base.as_str()], &bak, &mut w).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), json);
        assert_eq!(fs::read_to_string(&bak).unwrap(), mk("\"andermans\""));
        assert_eq!(w.len(), 1);
        // Unchanged compared to the plan: no .bak.
        let bak2 = t.path().join("r.1.game.json.bak");
        fs::write(&path, &base).unwrap();
        let mut w = Vec::new();
        perform_manifest(&path, &json, &[base.as_str()], &bak2, &mut w).unwrap();
        assert!(w.is_empty() && !bak2.exists());
        // Other game: refused.
        fs::write(&path, mk("").replace("\"a\"", "\"b\"")).unwrap();
        assert!(perform_manifest(&path, &json, &[], &bak2, &mut w).is_err());
    }

    #[test]
    fn archive_retry_is_journaled() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let p = ready(&lab, &mut job);
        fs::remove_file(lab.inbox("Gladiator Who Fucks v0.9.rar")).unwrap();
        job.state = JobState::Placing;
        lab.with_env(1 << 40, |env| place_job(&mut job, &p, env));
        let before = load_run(&journal_path(&lab.lib, &job.id))
            .unwrap()
            .entries
            .len();
        lab.put_archive("Gladiator Who Fucks v0.9.rar");
        lab.act(&mut job, UserAction::Retry);
        retry_archive_move(&lab.lib, &mut job, 9);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let run = load_run(&journal_path(&lab.lib, &job.id)).unwrap();
        assert!(run.entries.len() > before);
        assert!(run.orphan_records.is_empty() && run.conflicting_intents.is_empty());
        assert!(
            run.entries
                .iter()
                .skip(before)
                .all(|e| matches!(e.state, EntryState::Done { .. }))
        );
    }

    #[test]
    fn corrupt_version_folder_in_manifest_is_attention() {
        use crate::fixtures::game_json;
        let lab = lab();
        let dir = lab.lib.join("common/TameIt2");
        fs::write(
            dir.join("game.json"),
            game_json(
                "22222222-2222-4222-8222-222222222222",
                "TameIt2",
                "..\\..\\inbox",
                crate::model::Engine::Unity,
            ),
        )
        .unwrap();
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        let out = lab.prep(&mut job, None, 1 << 40);
        assert!(
            matches!(
                out,
                PrepareOutcome::Attention(AttentionReason::Failed { .. })
            ),
            "{out:?}"
        );
    }

    #[test]
    fn external_archive_untouched() {
        let lab = lab();
        let ext = lab.root.join("elders");
        fs::create_dir_all(&ext).unwrap();
        let path = ext.join("Gladiator Who Fucks v0.9.rar");
        fs::write(&path, "extern").unwrap();
        let mut job = lab.job_at(&path, true);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert_eq!(fs::read_to_string(&path).unwrap(), "extern");
        let m = lab.manifest("Gladiator Who Fucks");
        assert_eq!(
            m.versions
                .iter()
                .find(|v| v.folder == "0.9")
                .unwrap()
                .source_archive,
            None
        );
        assert_eq!(job.result.as_ref().unwrap().archived_to, None);
        assert!(!needs_archive_retry(&job));
        assert!(!lab.lib.join("archive/2026-12-01").exists());
    }

    // --- moving dragged archives (R1) ---

    const GL: &str = "Gladiator Who Fucks v0.9.rar";

    /// An external archive outside the library, as a dragged file (`move_after`).
    fn dropped(lab: &Lab, name: &str) -> (PathBuf, ImportJob) {
        let dir = lab.root.join("elders");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, "extern").unwrap();
        let mut job = lab.job_at(&path, true);
        job.move_after = true;
        (path, job)
    }

    fn deletion_lines(lab: &Lab) -> Vec<serde_json::Value> {
        let p = crate::import::import_dir(&lab.lib).join("deletions.jsonl");
        fs::read_to_string(p)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn archive_files(lab: &Lab) -> Vec<String> {
        names(&lab.lib.join("archive/2026-12-01"))
    }

    #[test]
    fn external_same_volume_moves_to_archive() {
        let lab = lab();
        let (path, mut job) = dropped(&lab, GL);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(!path.exists());
        assert_eq!(
            fs::read_to_string(lab.lib.join("archive/2026-12-01").join(GL)).unwrap(),
            "extern"
        );
        let m = lab.manifest("Gladiator Who Fucks");
        assert_eq!(
            m.versions
                .iter()
                .find(|v| v.folder == "0.9")
                .unwrap()
                .source_archive
                .as_deref(),
            Some(r"archive\2026-12-01\Gladiator Who Fucks v0.9.rar")
        );
        assert!(job.result.as_ref().unwrap().archived_to.is_some());
        // Rename: no delete line needed.
        assert!(deletion_lines(&lab).is_empty());
    }

    #[test]
    fn external_other_volume_copies_then_deletes_with_journal() {
        let mut lab = lab();
        lab.other_volume = true;
        let (path, mut job) = dropped(&lab, GL);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(!path.exists());
        assert_eq!(archive_files(&lab), vec![GL.to_string()]);
        assert_eq!(
            fs::read_to_string(lab.lib.join("archive/2026-12-01").join(GL)).unwrap(),
            "extern"
        );
        let lines = deletion_lines(&lab);
        let steps: Vec<&str> = lines.iter().map(|l| l["step"].as_str().unwrap()).collect();
        assert_eq!(steps, vec!["intent", "done"]);
        assert_eq!(lines[0]["file"].as_str().unwrap(), path.to_string_lossy());
        assert_eq!(lines[0]["size"], 6);
        assert!(job.result.as_ref().unwrap().archived_to.is_some());
    }

    fn two_part_job(lab: &mut Lab) -> (PathBuf, PathBuf, ImportJob) {
        let a = lab.ex.archives["tameit2-prod-pc-0.13.0.239.7z"].clone();
        lab.ex
            .archives
            .insert("tameit2-prod-pc-0.13.0.239.7z.001".into(), a);
        let dir = lab.root.join("elders");
        fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("TameIt2-prod-PC-0.13.0.239.7z.001");
        let p2 = dir.join("TameIt2-prod-PC-0.13.0.239.7z.002");
        fs::write(&p1, "deel een").unwrap();
        fs::write(&p2, "deel twee!").unwrap();
        let mut job = lab.job_at(&p1, true);
        let stamp2 = lab.job_at(&p2, true).parts.remove(0);
        job.parts.push(stamp2);
        job.total_bytes += job.parts[1].size;
        job.move_after = true;
        (p1, p2, job)
    }

    #[test]
    fn copy_failure_keeps_originals_and_cleans_copies() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut lab = lab();
        lab.other_volume = true;
        let (p1, p2, mut job) = two_part_job(&mut lab);
        let p = ready(&lab, &mut job);
        job.state = JobState::Placing;
        // Part 2 cannot be read (opened exclusively): copying that part fails.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&p2)
            .unwrap();
        lab.with_env(1 << 40, |env| place_job(&mut job, &p, env));
        assert_eq!(job.state, JobState::Attention, "{:?}", job.attention);
        assert!(matches!(
            job.attention,
            Some(AttentionReason::ArchiveMoveFailed { .. })
        ));
        assert!(
            p1.exists() && p2.exists(),
            "originelen moeten blijven staan"
        );
        assert!(archive_files(&lab).is_empty(), "{:?}", archive_files(&lab));
        assert!(deletion_lines(&lab).is_empty());
        assert!(needs_archive_retry(&job));
        // After releasing it the retry succeeds without extracting again.
        drop(lock);
        lab.act(&mut job, UserAction::Retry);
        retry_archive_move(&lab.lib, &mut job, 9);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(!p1.exists() && !p2.exists());
        assert_eq!(archive_files(&lab).len(), 2);
        assert_eq!(deletion_lines(&lab).len(), 4);
    }

    #[test]
    fn setting_off_keeps_archive_in_place() {
        let mut lab = lab();
        lab.move_dropped = false;
        let (path, mut job) = dropped(&lab, GL);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(path.exists());
        assert!(!lab.lib.join("archive/2026-12-01").exists());
        assert_eq!(job.result.as_ref().unwrap().archived_to, None);
    }

    #[test]
    fn import_folder_jobs_are_never_moved() {
        let lab = lab();
        let (path, mut job) = dropped(&lab, GL);
        job.move_after = false;
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(path.exists());
        assert!(!lab.lib.join("archive/2026-12-01").exists());
    }

    #[test]
    fn failed_import_moves_nothing() {
        let lab = lab();
        let (path, mut job) = dropped(&lab, "kapot.zip");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Attention);
        assert!(path.exists());
        assert!(!lab.lib.join("archive/2026-12-01").exists());
        assert!(deletion_lines(&lab).is_empty());
    }

    #[test]
    fn dropped_file_inside_library_is_not_moved() {
        let lab = lab();
        let dir = lab.lib.join("elders");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(GL);
        fs::write(&path, "intern").unwrap();
        let mut job = lab.job_at(&path, true);
        job.move_after = true;
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(path.exists());
        assert!(!lab.lib.join("archive/2026-12-01").exists());
    }
}
