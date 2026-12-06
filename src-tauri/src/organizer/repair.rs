//! Repairing a loose game folder: the game files were put by hand directly in
//! `common\<Game>` (without a version folder). The proposal moves them to a NEW version folder
//! `common\<Game>\<version>` and sets `game.json` to exactly that one version.
//!
//! Rules (see also AGENTS.md, rule 3):
//! - Only inside the game folder itself; everything via the organizer journal (`MkDir`, `Move`,
//!   `WriteManifest`), so undo, resume and the list of earlier runs work along.
//! - First create the version folder, then move the parts into it; we never move the game folder itself or a
//!   folder into itself.
//! - What stays: `_media`, `_attachments`, `_bijlagen`, `game.json` (and variants) and
//!   everything with a leading dot.
//! - Attachment types (`.zip/.rar/.7z/.pdf/.mp4/.mkv`) go to `_attachments` (never overwrite:
//!   an existing name gets a sequence number). If only the old `_bijlagen` exists, it is
//!   first renamed (without deleting) to `_attachments`.
//! - Everything else (files and folders, including a nested folder with the name of the game that has an
//!   exe of its own) goes along to the version folder.
//! - Links (junctions/symlinks) are never followed or moved: a proposal with a link
//!   among the parts to move is blocked.
//! - `game.json` gets exactly one version; all other fields (metadata, media, play time,
//!   sources, `userEdited`, `playWith`, ...) stay. The old text is in the journal.
//! - Never delete.

use crate::attachments::{ATTACH_DIR, LEGACY_ATTACH_DIR, is_reparse};
use crate::foldernames::{sanitize_component, unique_file_name};
use crate::fsops::extended;
use crate::i18n::tr;
use crate::journal::Action;
use crate::manifest::{
    GameManifest, MANIFEST_FILE, ManifestLaunch, ManifestVersion, read_manifest, to_json,
};
use crate::naming::parse_name;
use crate::organizer::exec::{self, ExecError, ExecReport, FailedAction, Progress};
use crate::organizer::plan::ReorgPlan;
use crate::scan::engine::detect_engine;
use crate::scan::exe::is_helper_exe;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// File types that go to `_attachments` as attachments.
const ATTACH_EXTS: &[&str] = &["zip", "rar", "7z", "pdf", "mp4", "mkv"];
const MEDIA_DIR: &str = "_media";
const MAX_VERSION_TXT: u64 = 4096;
const MAX_VERSION_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RepairKind {
    /// To the new version folder.
    Game,
    /// To `_attachments`.
    Attachment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionSource {
    VersionTxt,
    FolderName,
    ExeName,
    Default,
    User,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairMove {
    pub name: String,
    pub from: PathBuf,
    pub to: PathBuf,
    pub kind: RepairKind,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairPlan {
    pub game_id: i64,
    pub title: String,
    pub game_dir: PathBuf,
    pub version_name: String,
    pub version_source: VersionSource,
    pub version_dir: PathBuf,
    pub moves: Vec<RepairMove>,
    /// The old `_bijlagen` is renamed to `_attachments` first.
    pub rename_legacy_attachments: bool,
    /// Reasons why this proposal cannot be executed (already translated).
    pub problems: Vec<String>,
    /// Points of attention that do not block execution (already translated), e.g. a folder
    /// to move that is itself a game root.
    pub warnings: Vec<String>,
}

impl RepairPlan {
    pub fn blocked(&self) -> bool {
        !self.problems.is_empty()
    }
}

struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    reparse: bool,
}

fn top_level(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut v: Vec<Entry> = Vec::new();
    for e in fs::read_dir(extended(dir))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let m = fs::symlink_metadata(extended(&e.path()))?;
        v.push(Entry {
            reparse: m.file_type().is_symlink() || is_reparse(&m),
            is_dir: m.is_dir(),
            path: dir.join(&name),
            name,
        });
    }
    v.sort_by_key(|e| e.name.to_lowercase());
    Ok(v)
}

/// Does this item stay in the game folder (does not go into the version folder or attachments)?
fn stays(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with('.')
        || n == MEDIA_DIR
        || n == ATTACH_DIR
        || n == LEGACY_ATTACH_DIR
        || n.starts_with("game.json")
}

fn is_attachment_file(e: &Entry) -> bool {
    !e.is_dir
        && Path::new(&e.name)
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .is_some_and(|x| ATTACH_EXTS.contains(&x.as_str()))
}

/// Does this folder look like a game root: an exe that is not a helper program, or a recognized
/// engine (a bare html folder does not count)?
fn is_game_root(dir: &Path) -> bool {
    let has_exe = top_level(dir).is_ok_and(|es| {
        es.iter().any(|e| {
            let n = e.name.to_lowercase();
            !e.is_dir && n.ends_with(".exe") && !is_helper_exe(&n)
        })
    });
    // A loose `index.html` (e.g. a manual) does not make a folder a game.
    has_exe
        || !matches!(
            detect_engine(dir),
            crate::model::Engine::Unknown | crate::model::Engine::Html
        )
}

/// Does the game folder already have real version folders: at least one subfolder (apart from `_media` etc.) and every
/// subfolder is itself a game root? Then this is a regular, ordered game.
fn has_real_versions(entries: &[Entry]) -> bool {
    let mut subs = entries
        .iter()
        .filter(|e| e.is_dir && !e.reparse && !stays(&e.name))
        .peekable();
    subs.peek().is_some() && subs.all(|e| is_game_root(&e.path))
}

/// `(loose, next_to_versions)`: does the game folder itself have loose game files (a file that does not
/// stay and is not an attachment) AND does it look like a game root (an exe that is not a
/// helper program, or a recognized engine)? Without real version folders the folder is "filled
/// by hand" (loose, repair); with real version folders they are merely loose files next to the
/// versions (soft: clean up to `_attachments`, the versions stay as they are). A regular
/// game with a loose readme file counts in neither case.
pub fn loose_state(game_dir: &Path) -> (bool, bool) {
    let Ok(entries) = top_level(game_dir) else {
        return (false, false);
    };
    let loose: Vec<&Entry> = entries
        .iter()
        .filter(|e| !e.is_dir && !e.reparse && !stays(&e.name) && !is_attachment_file(e))
        .collect();
    if loose.is_empty() {
        return (false, false);
    }
    let has_exe = loose.iter().any(|e| {
        let n = e.name.to_lowercase();
        n.ends_with(".exe") && !is_helper_exe(&n)
    });
    if !(has_exe || detect_engine(game_dir) != crate::model::Engine::Unknown) {
        return (false, false);
    }
    if has_real_versions(&entries) {
        (false, true)
    } else {
        (true, false)
    }
}

/// Must this game folder be repaired (loose game files without real version folders)?
pub fn loose_game_files(game_dir: &Path) -> bool {
    loose_state(game_dir).0
}

/// Is this a "version-like" short text (starts with a digit, possibly after `v`/`version`)?
/// Returns the version without prefix.
fn version_like(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut s = line;
    let lower = s.to_lowercase();
    if lower.starts_with("version") {
        s = s["version".len()..].trim_start_matches([' ', ':', '\t']);
    }
    if let Some(rest) = s.strip_prefix(['v', 'V'])
        && rest.starts_with(|c: char| c.is_ascii_digit())
    {
        s = rest;
    }
    let ok_chars = s
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | ' ' | '(' | ')'));
    (!s.is_empty()
        && s.chars().count() <= MAX_VERSION_LEN
        && s.starts_with(|c: char| c.is_ascii_digit())
        && ok_chars)
        .then(|| s.trim().to_string())
}

fn read_version_txt(entries: &[Entry]) -> Option<String> {
    let e = entries
        .iter()
        .find(|e| !e.is_dir && !e.reparse && e.name.eq_ignore_ascii_case("version.txt"))?;
    let meta = fs::metadata(extended(&e.path)).ok()?;
    if meta.len() > MAX_VERSION_TXT {
        return None;
    }
    let bytes = fs::read(extended(&e.path)).ok()?;
    let text = if let Some(b) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16(&units).ok()?
    } else {
        let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        String::from_utf8(b.to_vec()).ok()?
    };
    version_like(&text)
}

/// Version name: `Version.txt`, otherwise the name parser on the folder name, then on the exe name, otherwise "1.0".
fn detect_version_name(game_dir: &Path, entries: &[Entry]) -> (String, VersionSource) {
    if let Some(v) = read_version_txt(entries) {
        return (sanitize_component(&v), VersionSource::VersionTxt);
    }
    if let Some(v) = game_dir
        .file_name()
        .and_then(|n| parse_name(&n.to_string_lossy()).version)
    {
        return (sanitize_component(&v), VersionSource::FolderName);
    }
    let exe = entries.iter().find(|e| {
        let n = e.name.to_lowercase();
        !e.is_dir && n.ends_with(".exe") && !is_helper_exe(&n)
    });
    if let Some(v) = exe.and_then(|e| {
        Path::new(&e.name)
            .file_stem()
            .and_then(|s| parse_name(&s.to_string_lossy()).version)
    }) {
        return (sanitize_component(&v), VersionSource::ExeName);
    }
    ("1.0".to_string(), VersionSource::Default)
}

/// May this be a version folder name? No path characters, no reserved names or folders that the
/// launcher itself uses.
pub fn valid_version_name(n: &str) -> bool {
    let l = n.to_lowercase();
    !n.is_empty()
        && n == n.trim()
        && sanitize_component(n) == n
        && !n.starts_with('.')
        && l != MEDIA_DIR
        && l != ATTACH_DIR
        && l != LEGACY_ATTACH_DIR
        && !l.starts_with("game.json")
}

/// Looks for a link (reparse point) in a folder tree (follows nothing).
fn find_link(dir: &Path) -> io::Result<Option<PathBuf>> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(extended(&d))? {
            let p = e?.path();
            let m = fs::symlink_metadata(extended(&p))?;
            if m.file_type().is_symlink() || is_reparse(&m) {
                return Ok(Some(p));
            }
            if m.is_dir() {
                stack.push(p);
            }
        }
    }
    Ok(None)
}

/// Names (lowercase) in a folder; if the folder is missing, nothing.
fn names_in(dir: &Path) -> HashSet<String> {
    fs::read_dir(extended(dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect()
}

fn plain_dir(p: &Path) -> Option<bool> {
    fs::symlink_metadata(extended(p))
        .ok()
        .map(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m))
}

/// Makes the proposal. Only reads; writes nothing. `version_name` is the user's edited name of the
/// version (`None` or empty: determine automatically).
pub fn plan_repair(game_id: i64, game_dir: &Path, version_name: Option<&str>) -> RepairPlan {
    let mut problems: Vec<String> = Vec::new();
    let folder = game_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let entries = match top_level(game_dir) {
        Ok(e) => e,
        Err(e) => {
            problems.push(tr(
                "repair.unreadable",
                &[
                    ("path", &game_dir.display().to_string()),
                    ("error", &e.to_string()),
                ],
            ));
            Vec::new()
        }
    };
    let title = match read_manifest(game_dir) {
        Ok(Some(m)) if !m.title.trim().is_empty() => m.title,
        Ok(Some(_)) => folder.clone(),
        Ok(None) => {
            problems.push(tr("repair.manifest_missing", &[]));
            folder.clone()
        }
        Err(e) => {
            problems.push(tr(
                "repair.manifest_unreadable",
                &[("error", &e.to_string())],
            ));
            folder.clone()
        }
    };
    let (version_name, version_source) = match version_name.map(str::trim).filter(|n| !n.is_empty())
    {
        Some(n) => (n.to_string(), VersionSource::User),
        None => detect_version_name(game_dir, &entries),
    };
    if !valid_version_name(&version_name) {
        problems.push(tr("repair.invalid_name", &[("name", &version_name)]));
    }
    let version_dir = game_dir.join(&version_name);
    if entries
        .iter()
        .any(|e| e.name.eq_ignore_ascii_case(&version_name))
    {
        problems.push(tr("repair.name_exists", &[("name", &version_name)]));
    }
    if !loose_game_files(game_dir) {
        problems.push(tr("repair.not_loose", &[]));
    }
    if lib_of(game_dir).is_ok_and(|lib| crate::organizer::merge::unfinished_run(&lib)) {
        problems.push(tr("repair.unfinished_run", &[]));
    }

    // The attachments folder: new, existing, or the old `_bijlagen` that we rename first.
    let attach_dir = game_dir.join(ATTACH_DIR);
    let legacy_dir = game_dir.join(LEGACY_ATTACH_DIR);
    let (has_new, has_legacy) = (
        fs::symlink_metadata(extended(&attach_dir)).is_ok(),
        fs::symlink_metadata(extended(&legacy_dir)).is_ok(),
    );
    let rename_legacy = !has_new && has_legacy;
    let mut taken: HashSet<String> = names_in(&attach_dir);
    taken.extend(names_in(&legacy_dir));

    let mut moves: Vec<RepairMove> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for e in entries.iter().filter(|e| !stays(&e.name)) {
        if e.reparse {
            problems.push(tr(
                "repair.link",
                &[("path", &e.path.display().to_string())],
            ));
            continue;
        }
        if e.is_dir {
            match find_link(&e.path) {
                Ok(None) => {}
                Ok(Some(l)) => {
                    problems.push(tr("repair.link", &[("path", &l.display().to_string())]));
                    continue;
                }
                Err(err) => {
                    problems.push(tr(
                        "repair.unreadable",
                        &[
                            ("path", &e.path.display().to_string()),
                            ("error", &err.to_string()),
                        ],
                    ));
                    continue;
                }
            }
        }
        if is_attachment_file(e) {
            let p = Path::new(&e.name);
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| e.name.clone());
            let ext = p
                .extension()
                .map(|x| format!(".{}", x.to_string_lossy()))
                .unwrap_or_default();
            let (unique, _) = unique_file_name(&stem, &ext, &mut taken);
            moves.push(RepairMove {
                name: e.name.clone(),
                from: e.path.clone(),
                to: attach_dir.join(unique),
                kind: RepairKind::Attachment,
                is_dir: false,
            });
        } else {
            // A folder that is itself a game root (e.g. a nested copy of the game) just goes
            // along, but the user sees it.
            if e.is_dir && is_game_root(&e.path) {
                warnings.push(tr("repair.nested_root", &[("name", &e.name)]));
            }
            moves.push(RepairMove {
                name: e.name.clone(),
                from: e.path.clone(),
                to: version_dir.join(&e.name),
                kind: RepairKind::Game,
                is_dir: e.is_dir,
            });
        }
    }
    // An attachments folder that is a link, we do not use.
    let any_attach = moves.iter().any(|m| m.kind == RepairKind::Attachment);
    for d in [&attach_dir, &legacy_dir] {
        if (any_attach || rename_legacy)
            && plain_dir(d) == Some(false)
            && fs::symlink_metadata(extended(d)).is_ok()
        {
            problems.push(tr("repair.link", &[("path", &d.display().to_string())]));
        }
    }
    if !moves.iter().any(|m| m.kind == RepairKind::Game) {
        problems.push(tr("repair.nothing_to_move", &[]));
    }
    RepairPlan {
        game_id,
        title,
        game_dir: game_dir.to_path_buf(),
        version_name,
        version_source,
        version_dir,
        moves,
        rename_legacy_attachments: rename_legacy,
        problems,
        warnings,
    }
}

/// Proposal "clean up loose files": an ordered game (real version folders) with loose
/// game files next to it. Only those loose FILES go to `_attachments`; version folders and
/// `game.json` are left alone. Only reads.
pub fn plan_tidy(game_id: i64, game_dir: &Path) -> RepairPlan {
    let mut plan = plan_tidy_inner(game_id, game_dir);
    if lib_of(game_dir).is_ok_and(|lib| crate::organizer::merge::unfinished_run(&lib)) {
        plan.problems.push(tr("repair.unfinished_run", &[]));
    }
    plan
}

fn plan_tidy_inner(game_id: i64, game_dir: &Path) -> RepairPlan {
    let mut problems: Vec<String> = Vec::new();
    let entries = top_level(game_dir).unwrap_or_else(|e| {
        problems.push(tr(
            "repair.unreadable",
            &[
                ("path", &game_dir.display().to_string()),
                ("error", &e.to_string()),
            ],
        ));
        Vec::new()
    });
    let title = match read_manifest(game_dir) {
        Ok(Some(m)) if !m.title.trim().is_empty() => m.title,
        _ => game_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    if !loose_state(game_dir).1 {
        problems.push(tr("tidy.nothing", &[]));
    }
    let attach_dir = game_dir.join(ATTACH_DIR);
    let legacy_dir = game_dir.join(LEGACY_ATTACH_DIR);
    let (has_new, has_legacy) = (
        fs::symlink_metadata(extended(&attach_dir)).is_ok(),
        fs::symlink_metadata(extended(&legacy_dir)).is_ok(),
    );
    let rename_legacy = !has_new && has_legacy;
    let mut taken: HashSet<String> = names_in(&attach_dir);
    taken.extend(names_in(&legacy_dir));
    let mut moves = Vec::new();
    for e in entries.iter().filter(|e| !e.is_dir && !stays(&e.name)) {
        if e.reparse {
            problems.push(tr(
                "repair.link",
                &[("path", &e.path.display().to_string())],
            ));
            continue;
        }
        let p = Path::new(&e.name);
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| e.name.clone());
        let ext = p
            .extension()
            .map(|x| format!(".{}", x.to_string_lossy()))
            .unwrap_or_default();
        let (unique, _) = unique_file_name(&stem, &ext, &mut taken);
        moves.push(RepairMove {
            name: e.name.clone(),
            from: e.path.clone(),
            to: attach_dir.join(unique),
            kind: RepairKind::Attachment,
            is_dir: false,
        });
    }
    for d in [&attach_dir, &legacy_dir] {
        if plain_dir(d) == Some(false) && fs::symlink_metadata(extended(d)).is_ok() {
            problems.push(tr("repair.link", &[("path", &d.display().to_string())]));
        }
    }
    RepairPlan {
        game_id,
        title,
        game_dir: game_dir.to_path_buf(),
        version_name: String::new(),
        version_source: VersionSource::Default,
        version_dir: game_dir.to_path_buf(),
        moves,
        rename_legacy_attachments: rename_legacy,
        problems,
        warnings: Vec::new(),
    }
}

/// Journal actions for the cleanup: only moves to `_attachments`.
pub fn tidy_reorg_plan(plan: &RepairPlan) -> Result<ReorgPlan, String> {
    if plan.blocked() {
        return Err(plan.problems.join("; "));
    }
    let lib = lib_of(&plan.game_dir)?;
    let attach_dir = plan.game_dir.join(ATTACH_DIR);
    let mut actions = Vec::new();
    if plan.rename_legacy_attachments {
        actions.push(Action::Move {
            from: plan.game_dir.join(LEGACY_ATTACH_DIR),
            to: attach_dir,
        });
    } else if fs::symlink_metadata(extended(&attach_dir)).is_err() {
        actions.push(Action::MkDir { path: attach_dir });
    }
    for m in &plan.moves {
        actions.push(Action::Move {
            from: m.from.clone(),
            to: m.to.clone(),
        });
    }
    Ok(ReorgPlan {
        id: format!("tidy-{}", plan.game_id),
        source: lib.clone(),
        target: lib,
        moves: Vec::new(),
        non_games: Vec::new(),
        problems: Vec::new(),
        actions,
        archive_links: Vec::new(),
    })
}

/// Read-only dry run of the cleanup.
pub fn tidy_check(plan: &RepairPlan) -> Vec<FailedAction> {
    match tidy_reorg_plan(plan) {
        Ok(r) => exec::dry_run_repair(&r),
        Err(e) => vec![FailedAction {
            description: tr("tidy.title", &[]),
            error: e,
            from: None,
            to: None,
        }],
    }
}

/// Executes the cleanup with a journal (same kind of run as a repair).
pub fn tidy_run(
    plan: &RepairPlan,
    run_id: &str,
    now: i64,
    ctl: exec::RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let reorg = tidy_reorg_plan(plan).map_err(invalid)?;
    exec::execute_repair(&reorg, run_id, now, ctl, progress)
}

/// A valid relative path (without `..`, prefix or root).
fn safe_rel(p: &Path) -> bool {
    use std::path::Component;
    !p.as_os_str().is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// The exe chosen by the user of an old (false) version, translated to the new
/// version folder, if that file will be there: the same relative place in the game folder (so in the
/// new version folder), or otherwise under the old version folder (which moves along). Otherwise nothing; then
/// the scanner decides. `game_dir` is the game folder BEFORE the move.
fn carried_launch(old: &GameManifest, game_dir: &Path) -> Option<ManifestLaunch> {
    let mut order: Vec<&ManifestVersion> = old.versions.iter().collect();
    // Stable: the default version first.
    order.sort_by_key(|v| old.default_version.as_deref() != Some(v.folder.as_str()));
    let is_file = |p: &Path| fs::symlink_metadata(extended(p)).is_ok_and(|m| m.is_file());
    let first_stays = |p: &Path| {
        p.components()
            .next()
            .is_some_and(|c| stays(&c.as_os_str().to_string_lossy()))
    };
    for v in order {
        let (true, Some(l)) = (v.user_override, v.launch.as_ref()) else {
            continue;
        };
        let (rel, make): (&PathBuf, fn(PathBuf) -> ManifestLaunch) = match l {
            ManifestLaunch::Exe(p) => (p, ManifestLaunch::Exe),
            ManifestLaunch::Html(p) => (p, ManifestLaunch::Html),
        };
        if !safe_rel(rel) {
            continue;
        }
        if !first_stays(rel) && is_file(&game_dir.join(rel)) {
            return Some(make(rel.clone()));
        }
        let nested = Path::new(&v.folder).join(rel);
        if safe_rel(&nested) && !first_stays(&nested) && is_file(&game_dir.join(&nested)) {
            return Some(make(nested));
        }
    }
    None
}

/// Builds `game.json` with exactly one version (`planned`) from the CURRENT manifest `cur`; everything
/// else stays. Play time, last played and added-on of the old (false) versions
/// go to the new version (never less than what the proposal already had). Idempotent: applying it
/// again to the result gives the same.
pub fn collapse_manifest(cur: &GameManifest, planned: &ManifestVersion) -> GameManifest {
    let mut m = cur.clone();
    let mut v = planned.clone();
    v.added_at = cur
        .versions
        .iter()
        .map(|x| x.added_at)
        .min()
        .map_or(planned.added_at, |a| a.min(planned.added_at));
    v.last_played = cur
        .versions
        .iter()
        .filter_map(|x| x.last_played)
        .max()
        .max(planned.last_played);
    v.playtime_secs = cur
        .versions
        .iter()
        .map(|x| x.playtime_secs)
        .sum::<u64>()
        .max(planned.playtime_secs);
    m.versions = vec![v];
    m.default_version = None;
    m
}

/// `game.json` with exactly one version (the new folder). The final text is rebuilt when
/// writing (under the metadata slot) with `collapse_manifest`.
fn repaired_manifest(
    old: &GameManifest,
    game_dir: &Path,
    folder: &str,
    engine: crate::model::Engine,
    now: i64,
) -> GameManifest {
    let p = parse_name(folder);
    let version = p.version.or_else(|| {
        folder
            .starts_with(|c: char| c.is_ascii_digit())
            .then(|| folder.to_string())
    });
    let launch = carried_launch(old, game_dir);
    let planned = ManifestVersion {
        folder: folder.to_string(),
        version,
        label: p.label,
        engine,
        user_override: launch.is_some(),
        launch,
        added_at: now,
        size_bytes: None,
        last_played: None,
        original_name: None,
        source_archive: None,
        file_count: None,
        playtime_secs: 0,
        extra: Default::default(),
    };
    collapse_manifest(old, &planned)
}

fn lib_of(game_dir: &Path) -> Result<PathBuf, String> {
    let common = game_dir.parent();
    match (common, common.and_then(Path::file_name)) {
        (Some(c), Some(n)) if n.eq_ignore_ascii_case("common") => c
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| tr("repair.not_in_common", &[])),
        _ => Err(tr("repair.not_in_common", &[])),
    }
}

/// Turns the proposal into journal actions (source == target == library, like "Map toevoegen").
/// Reads `game.json` again, so that changes since the proposal are not lost.
pub fn repair_reorg_plan(plan: &RepairPlan, now: i64) -> Result<ReorgPlan, String> {
    if plan.blocked() {
        return Err(plan.problems.join("; "));
    }
    let lib = lib_of(&plan.game_dir)?;
    let old = match read_manifest(&plan.game_dir) {
        Ok(Some(m)) => m,
        Ok(None) => return Err(tr("repair.manifest_missing", &[])),
        Err(e) => {
            return Err(tr(
                "repair.manifest_unreadable",
                &[("error", &e.to_string())],
            ));
        }
    };
    let engine = detect_engine(&plan.game_dir);
    let new = repaired_manifest(&old, &plan.game_dir, &plan.version_name, engine, now);
    let mut actions = vec![Action::MkDir {
        path: plan.version_dir.clone(),
    }];
    let attach_dir = plan.game_dir.join(ATTACH_DIR);
    let any_attach = plan.moves.iter().any(|m| m.kind == RepairKind::Attachment);
    if plan.rename_legacy_attachments {
        actions.push(Action::Move {
            from: plan.game_dir.join(LEGACY_ATTACH_DIR),
            to: attach_dir.clone(),
        });
    } else if any_attach && fs::symlink_metadata(extended(&attach_dir)).is_err() {
        actions.push(Action::MkDir { path: attach_dir });
    }
    for kind in [RepairKind::Game, RepairKind::Attachment] {
        for m in plan.moves.iter().filter(|m| m.kind == kind) {
            actions.push(Action::Move {
                from: m.from.clone(),
                to: m.to.clone(),
            });
        }
    }
    actions.push(Action::WriteManifest {
        path: plan.game_dir.join(MANIFEST_FILE),
        json: to_json(&new),
    });
    Ok(ReorgPlan {
        id: format!("repair-{}", plan.game_id),
        source: lib.clone(),
        target: lib,
        moves: Vec::new(),
        non_games: Vec::new(),
        problems: Vec::new(),
        actions,
        archive_links: Vec::new(),
    })
}

fn invalid(e: String) -> ExecError {
    ExecError::Journal(io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// Read-only dry run of the proposal.
pub fn repair_check(plan: &RepairPlan, now: i64) -> Vec<FailedAction> {
    match repair_reorg_plan(plan, now) {
        Ok(r) => exec::dry_run_repair(&r),
        Err(e) => vec![FailedAction {
            description: tr("repair.title", &[]),
            error: e,
            from: None,
            to: None,
        }],
    }
}

/// Executes the proposal with a journal. The caller checks the dry run beforehand.
pub fn repair_run(
    plan: &RepairPlan,
    run_id: &str,
    now: i64,
    ctl: exec::RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let reorg = repair_reorg_plan(plan, now).map_err(invalid)?;
    exec::execute_repair(&reorg, run_id, now, ctl, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{journal_dir, list_runs};
    use std::fs;
    use tempfile::tempdir;

    const R1: &str = "20261203-100000-aaaa";

    /// Mirrors `common\Heartful Maman` from practice.
    fn heartful(lib: &Path) -> PathBuf {
        let g = lib.join("common").join("Heartful Maman");
        for f in [
            "Maman.exe",
            "Maman.ain",
            "MamanCG.afa",
            "MamanSound.afa",
            "AliceStart.ini",
            "Maman.exe.le.config",
            "Uninstaller.exe",
            "Data/a.bin",
            "Data/sub/b.bin",
            "License/license.txt",
            "Manual/index.html",
            "backup/save.dat",
            "Heartful Maman/Maman.exe",
            "Heartful Maman/Data/c.bin",
            "_media/cover.jpg",
            "Heartful Maman.rar",
            "walkthrough.pdf",
            "preview.mp4",
            "Maman Heart eng.zip",
            "heartfulmaman_azraelex.zip",
        ] {
            let p = g.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, f.as_bytes()).unwrap();
        }
        fs::write(g.join("Version.txt"), "1.00").unwrap();
        let ver = |folder: &str| {
            format!(
                r#"{{"folder":"{folder}","version":null,"label":null,"engine":"unknown","launch":null,
                "userOverride":false,"addedAt":{},"lastPlayed":{},"playtimeSecs":{}}}"#,
                if folder == "Data" { 40 } else { 50 },
                if folder == "backup" { 900 } else { 100 },
                if folder == "Data" { 30 } else { 0 }
            )
        };
        let vs: Vec<String> = ["Data", "License", "Manual", "backup"]
            .iter()
            .map(|f| ver(f))
            .collect();
        let json = format!(
            r#"{{"schema":1,"id":"3feaf33c","title":"Heartful Maman","versions":[{}],
            "defaultVersion":"Data","sources":[{{"site":"f95","url":"https://x/1","baselineVersion":"1.0"}}],
            "tags":["a","b"],"description":"mijn tekst","developer":"Dev","lastPlayed":777,
            "playtimeSecs":3600,"addedAt":5,"userEdited":["description"],
            "media":{{"cover":"cover.jpg"}},"playWith":"mtool","hints":{{"x":1}}}}"#,
            vs.join(",")
        );
        // Through serde, so that it is a valid manifest.
        let m: GameManifest = serde_json::from_str(&json).unwrap();
        fs::write(g.join("game.json"), to_json(&m)).unwrap();
        g
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(lib.join("common")).unwrap();
        let g = heartful(&lib);
        (t, lib, g)
    }

    fn run(plan: &RepairPlan, id: &str) -> ExecReport {
        repair_run(plan, id, 1000, exec::RunCtl::default(), &mut |_| {}).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn junction(link: &Path, target: &Path) {
        let st = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(st.status.success(), "mklink mislukt");
    }

    #[test]
    fn loose_files_flagged() {
        let (_t, _lib, g) = setup();
        assert!(loose_game_files(&g));
        // Regular game: version folders and a loose readme file.
        let t = tempdir().unwrap();
        let n = t.path().join("Normal");
        for f in ["1.0/Game.exe", "2.0/Game.exe", "readme.txt", "_media/c.jpg"] {
            let p = n.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"").unwrap();
        }
        assert!(!loose_game_files(&n));
        // Only attachments loose: no reason to repair.
        let a = t.path().join("OnlyAttach");
        fs::create_dir_all(a.join("1.0")).unwrap();
        fs::write(a.join("1.0/Game.exe"), b"").unwrap();
        fs::write(a.join("guide.pdf"), b"").unwrap();
        fs::write(a.join("game.json"), b"{}").unwrap();
        assert!(!loose_game_files(&a));
        // Engine without a loose exe (html game).
        let h = t.path().join("Html");
        fs::create_dir_all(&h).unwrap();
        fs::write(h.join("index.html"), b"").unwrap();
        assert!(loose_game_files(&h));
    }

    #[test]
    fn version_name_sources() {
        let (_t, _lib, g) = setup();
        let p = plan_repair(1, &g, None);
        assert_eq!(
            (p.version_name.as_str(), p.version_source),
            ("1.00", VersionSource::VersionTxt)
        );
        // No Version.txt: name parser on the folder name.
        let t = tempdir().unwrap();
        let a = t.path().join("Alpha v2.5");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("Alpha.exe"), b"").unwrap();
        let p = plan_repair(1, &a, None);
        assert_eq!(
            (p.version_name.as_str(), p.version_source),
            ("2.5", VersionSource::FolderName)
        );
        // Nothing usable: "1.0". A Version.txt with prose does not count.
        let b = t.path().join("Beta");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("Beta.exe"), b"").unwrap();
        fs::write(
            b.join("Version.txt"),
            "This game was made by somebody, enjoy it a lot",
        )
        .unwrap();
        let p = plan_repair(1, &b, None);
        assert_eq!(
            (p.version_name.as_str(), p.version_source),
            ("1.0", VersionSource::Default)
        );
        // Custom name; an invalid name blocks.
        let p = plan_repair(1, &b, Some(" 3.1 "));
        assert_eq!(
            (p.version_name.as_str(), p.version_source),
            ("3.1", VersionSource::User)
        );
        assert!(plan_repair(1, &b, Some("a/b")).blocked());
        assert!(plan_repair(1, &b, Some("_media")).blocked());
        assert_eq!(
            version_like("Version: v1.2.3\nrest").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(version_like("v0.5b").as_deref(), Some("0.5b"));
        assert!(version_like("hello 1.0").is_none());
    }

    #[test]
    fn repair_moves_into_version_and_attachments() {
        let (_t, lib, g) = setup();
        let plan = plan_repair(7, &g, None);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert!(repair_check(&plan, 1000).is_empty());
        let rep = run(&plan, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let v = g.join("1.00");
        // Game files and own subfolders (including the nested folder with the game name) are in the version.
        for f in [
            "Maman.exe",
            "Maman.ain",
            "MamanCG.afa",
            "AliceStart.ini",
            "Maman.exe.le.config",
            "Uninstaller.exe",
            "Version.txt",
            "Data/a.bin",
            "Data/sub/b.bin",
            "License/license.txt",
            "Manual/index.html",
            "backup/save.dat",
            "Heartful Maman/Maman.exe",
            "Heartful Maman/Data/c.bin",
        ] {
            assert!(v.join(f).is_file(), "{f}");
        }
        // Attachments in `_attachments`, `_media` and `game.json` stay.
        for f in [
            "Heartful Maman.rar",
            "walkthrough.pdf",
            "preview.mp4",
            "Maman Heart eng.zip",
            "heartfulmaman_azraelex.zip",
        ] {
            assert!(g.join("_attachments").join(f).is_file(), "{f}");
        }
        assert_eq!(names(&g), ["1.00", "_attachments", "_media", "game.json"]);
        assert!(g.join("_media/cover.jpg").is_file());
        // game.json: exactly one version, the rest left alone.
        let m = read_manifest(&g).unwrap().unwrap();
        assert_eq!(m.versions.len(), 1);
        let ver = &m.versions[0];
        assert_eq!(ver.folder, "1.00");
        assert_eq!(ver.version.as_deref(), Some("1.00"));
        assert_eq!(ver.engine, crate::model::Engine::AliceSoft);
        assert_eq!(ver.added_at, 40);
        assert_eq!(ver.last_played, Some(900));
        assert_eq!(ver.playtime_secs, 30);
        assert_eq!(m.default_version, None);
        assert_eq!(m.id, "3feaf33c");
        assert_eq!(m.title, "Heartful Maman");
        assert_eq!(m.playtime_secs, 3600);
        assert_eq!(m.last_played, Some(777));
        assert_eq!(m.description.as_deref(), Some("mijn tekst"));
        assert_eq!(m.developer.as_deref(), Some("Dev"));
        assert_eq!(m.tags, ["a", "b"]);
        assert_eq!(m.user_edited, ["description"]);
        assert_eq!(m.play_with, Some(crate::manifest::PlayWith::Mtool));
        assert_eq!(
            m.media.as_ref().and_then(|x| x.cover.as_deref()),
            Some("cover.jpg")
        );
        assert_eq!(m.sources.len(), 1);
        assert_eq!(
            m.hints.as_ref().and_then(|h| h.extra.get("x")),
            Some(&serde_json::json!(1))
        );
        // The journal knows the run (merge label `repair`).
        let runs = list_runs(&journal_dir(&lib)).unwrap();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].ended);
        assert_eq!(
            exec::merge_label(&journal_dir(&lib).join(format!("{R1}.jsonl")), R1),
            "repair"
        );
        // Scan again: one version, engine AliceSoft, no longer loose.
        let mut l = crate::library::Library::open(&lib, "PC").unwrap();
        l.rescan().unwrap();
        let games = l.games().unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].versions.len(), 1);
        assert_eq!(games[0].versions[0].engine, crate::model::Engine::AliceSoft);
        assert!(!games[0].loose_files && !games[0].needs_attention);
        assert!(games[0].versions[0].target.is_some());
    }

    #[test]
    fn repair_attachments_never_overwrite_and_legacy_dir_is_renamed() {
        let (_t, _lib, g) = setup();
        fs::create_dir_all(g.join("_bijlagen")).unwrap();
        fs::write(g.join("_bijlagen/walkthrough.pdf"), b"oud").unwrap();
        let plan = plan_repair(1, &g, None);
        assert!(plan.rename_legacy_attachments);
        let rep = run(&plan, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(!g.join("_bijlagen").exists());
        assert_eq!(
            fs::read(g.join("_attachments/walkthrough.pdf")).unwrap(),
            b"oud"
        );
        assert_eq!(
            fs::read(g.join("_attachments/walkthrough (2).pdf")).unwrap(),
            b"walkthrough.pdf"
        );
    }

    #[test]
    fn repair_undo_restores() {
        let (_t, lib, g) = setup();
        let before_json = fs::read_to_string(g.join("game.json")).unwrap();
        let snap = |d: &Path| {
            fn go(base: &Path, d: &Path, out: &mut Vec<String>) {
                for e in fs::read_dir(d).unwrap().flatten() {
                    let p = e.path();
                    out.push(p.strip_prefix(base).unwrap().to_string_lossy().into_owned());
                    if p.is_dir() {
                        go(base, &p, out);
                    }
                }
            }
            let mut v = Vec::new();
            go(d, d, &mut v);
            v.sort();
            v
        };
        let before = snap(&g);
        let plan = plan_repair(1, &g, None);
        let rep = run(&plan, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert_ne!(snap(&g), before);
        let jp = journal_dir(&lib).join(format!("{R1}.jsonl"));
        let undo = exec::undo(&jp, 2000, &mut |_| {}).unwrap();
        assert!(undo.failed.is_empty(), "{:?}", undo.failed);
        assert_eq!(snap(&g), before);
        assert_eq!(
            fs::read_to_string(g.join("game.json")).unwrap(),
            before_json
        );
        assert!(!g.join("1.00").exists() && !g.join("_attachments").exists());
    }

    #[test]
    fn repair_refuses_junctions() {
        let (t, _lib, g) = setup();
        let outside = t.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("x.bin"), b"x").unwrap();
        // A link at the top level.
        junction(&g.join("LinkTop"), &outside);
        let plan = plan_repair(1, &g, None);
        assert!(plan.blocked(), "{:?}", plan.problems);
        assert!(plan.problems.iter().any(|p| p.contains("LinkTop")));
        assert!(repair_reorg_plan(&plan, 1).is_err());
        assert!(repair_run(&plan, R1, 1, exec::RunCtl::default(), &mut |_| {}).is_err());
        assert!(g.join("Maman.exe").is_file() && !g.join("1.00").exists());
        fs::remove_dir(g.join("LinkTop")).unwrap();
        // A link deeper inside a folder to move.
        junction(&g.join("Data").join("LinkDeep"), &outside);
        let plan = plan_repair(1, &g, None);
        assert!(plan.blocked());
        assert!(plan.problems.iter().any(|p| p.contains("LinkDeep")));
        assert!(outside.join("x.bin").is_file());
    }

    #[test]
    fn repair_refuses_clashing_or_missing() {
        let (_t, _lib, g) = setup();
        // An existing subfolder with the same name as the new version folder.
        let p = plan_repair(1, &g, Some("Data"));
        assert!(p.blocked());
        assert!(repair_check(&p, 1).len() == 1);
        // A regular game is not "repaired".
        let t = tempdir().unwrap();
        let n = t.path().join("common").join("Normal");
        fs::create_dir_all(n.join("1.0")).unwrap();
        fs::write(n.join("1.0/Game.exe"), b"").unwrap();
        fs::write(n.join("game.json"), b"{}").unwrap();
        assert!(plan_repair(1, &n, None).blocked());
    }

    /// Heartful Maman as in practice: helper exes next to Maman.exe and an earlier manual
    /// exe choice on the nested folder.
    fn heartful_with_override(lib: &Path, launch: &str) -> PathBuf {
        let g = heartful(lib);
        for f in ["ResetConfig.exe", "OpenSaveFolder.exe"] {
            fs::write(g.join(f), b"x").unwrap();
        }
        let mut m = read_manifest(&g).unwrap().unwrap();
        let mut nested = m.versions[0].clone();
        nested.folder = "Heartful Maman".into();
        nested.user_override = true;
        nested.launch = Some(ManifestLaunch::Exe(PathBuf::from(launch)));
        m.versions.push(nested);
        fs::write(g.join("game.json"), to_json(&m)).unwrap();
        g
    }

    #[test]
    fn repair_keeps_a_valid_exe_choice_and_play_target_is_maman() {
        let t = tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(lib.join("common")).unwrap();
        let g = heartful_with_override(&lib, "Maman.exe");
        let plan = plan_repair(1, &g, None);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        let rep = run(&plan, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let m = read_manifest(&g).unwrap().unwrap();
        assert_eq!(m.versions.len(), 1);
        assert!(m.versions[0].user_override);
        assert_eq!(
            m.versions[0].launch,
            Some(ManifestLaunch::Exe(PathBuf::from("Maman.exe")))
        );
        // Real scan: the play target is Maman.exe in the new version folder.
        let mut l = crate::library::Library::open(&lib, "PC-A").unwrap();
        l.rescan().unwrap();
        let games = l.games().unwrap();
        let v = &games[0].versions[0];
        assert_eq!(
            v.target,
            Some(crate::model::LaunchTarget::Exe(
                g.join("1.00").join("Maman.exe")
            ))
        );
    }

    #[test]
    fn repair_without_override_lets_the_scanner_skip_helpers() {
        let t = tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(lib.join("common")).unwrap();
        let g = heartful_with_override(&lib, "Maman.exe");
        // Broken choice: file exists nowhere, not even under the nested folder.
        let mut m = read_manifest(&g).unwrap().unwrap();
        m.versions[4].launch = Some(ManifestLaunch::Exe(PathBuf::from("Nope.exe")));
        fs::write(g.join("game.json"), to_json(&m)).unwrap();
        let rep = run(&plan_repair(1, &g, None), R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let m = read_manifest(&g).unwrap().unwrap();
        assert!(!m.versions[0].user_override && m.versions[0].launch.is_none());
        let mut l = crate::library::Library::open(&lib, "PC-A").unwrap();
        l.rescan().unwrap();
        let v = &l.games().unwrap()[0].versions[0];
        assert_eq!(
            v.target,
            Some(crate::model::LaunchTarget::Exe(
                g.join("1.00").join("Maman.exe")
            ))
        );
    }

    #[test]
    fn repair_maps_a_nested_exe_choice_into_the_moved_folder() {
        let t = tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(lib.join("common")).unwrap();
        let g = heartful_with_override(&lib, "Data/../x.exe");
        // `..` is never valid: no adoption.
        assert!(carried_launch(&read_manifest(&g).unwrap().unwrap(), &g).is_none());
        // Only present under the old version folder.
        let mut m = read_manifest(&g).unwrap().unwrap();
        m.versions[4].launch = Some(ManifestLaunch::Exe(PathBuf::from("Data/c.bin")));
        assert_eq!(
            carried_launch(&m, &g),
            Some(ManifestLaunch::Exe(PathBuf::from(
                "Heartful Maman/Data/c.bin"
            )))
        );
    }

    #[test]
    fn stray_setup_exe_next_to_real_versions_is_not_loose() {
        let t = tempdir().unwrap();
        let n = t.path().join("Normal");
        for f in [
            "v0.5/Game.exe",
            "v0.6/Game.exe",
            "Setup.exe",
            "_media/c.jpg",
        ] {
            let p = n.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"").unwrap();
        }
        assert_eq!(loose_state(&n), (false, true));
        assert!(!loose_game_files(&n));
        // A version folder without a game root: still "filled by hand".
        fs::create_dir_all(n.join("docs")).unwrap();
        fs::write(n.join("docs/a.txt"), b"").unwrap();
        assert_eq!(loose_state(&n), (true, false));
        // Heartful stays loose.
        let (_t, _lib, g) = setup();
        assert_eq!(loose_state(&g), (true, false));
    }

    #[test]
    fn tidy_moves_only_loose_files_and_never_touches_versions() {
        let t = tempdir().unwrap();
        let lib = t.path().join("lib");
        let g = lib.join("common").join("Normal");
        for f in [
            "v0.5/Game.exe",
            "v0.6/Game.exe",
            "Setup.exe",
            "notes.txt",
            "x.zip",
        ] {
            let p = g.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f.as_bytes()).unwrap();
        }
        fs::write(g.join("game.json"), b"{}").unwrap();
        let before_json = fs::read_to_string(g.join("game.json")).unwrap();
        let plan = plan_tidy(1, &g);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert!(
            plan.moves
                .iter()
                .all(|m| m.kind == RepairKind::Attachment && !m.is_dir)
        );
        let rep = tidy_run(&plan, R1, 1, exec::RunCtl::default(), &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert_eq!(names(&g), ["_attachments", "game.json", "v0.5", "v0.6"]);
        assert!(g.join("_attachments/Setup.exe").is_file());
        assert!(g.join("v0.5/Game.exe").is_file() && g.join("v0.6/Game.exe").is_file());
        assert_eq!(
            fs::read_to_string(g.join("game.json")).unwrap(),
            before_json
        );
        // Nothing left to do.
        assert!(plan_tidy(1, &g).blocked());
        // Undo puts everything back.
        let jp = journal_dir(&lib).join(format!("{R1}.jsonl"));
        let undo = exec::undo(&jp, 2, &mut |_| {}).unwrap();
        assert!(undo.failed.is_empty(), "{:?}", undo.failed);
        assert!(g.join("Setup.exe").is_file() && !g.join("_attachments").exists());
        // A genuinely loose (Heartful) folder is not a tidy case.
        let (_t2, _l2, h) = setup();
        assert!(plan_tidy(1, &h).blocked());
    }

    #[test]
    fn plan_warns_about_a_nested_game_root_but_stays_unblocked() {
        let (_t, _lib, g) = setup();
        let plan = plan_repair(1, &g, None);
        assert!(!plan.blocked());
        assert_eq!(plan.warnings.len(), 1, "{:?}", plan.warnings);
        assert!(plan.warnings[0].contains("Heartful Maman"));
    }

    #[test]
    fn unfinished_run_blocks_a_new_repair_plan() {
        use crate::organizer::exec::CrashPoint;
        let (_t, lib, g) = setup();
        let plan = plan_repair(1, &g, None);
        let reorg = repair_reorg_plan(&plan, 1000).unwrap();
        exec::execute_repair_crashing(&reorg, R1, 2, CrashPoint::AfterIntent).unwrap();
        let again = plan_repair(1, &g, None);
        assert!(again.blocked(), "{:?}", again.problems);
        assert!(
            again
                .problems
                .iter()
                .any(|p| *p == tr("repair.unfinished_run", &[]))
        );
        let _ = lib;
    }

    #[test]
    fn repair_crash_then_resume_finishes_and_undo_restores() {
        use crate::organizer::exec::CrashPoint;
        for at in [CrashPoint::AfterIntent, CrashPoint::AfterAction] {
            // In the middle of the moves and when writing game.json (last action).
            for from_end in [false, true] {
                let (_t, lib, g) = setup();
                let before_json = fs::read_to_string(g.join("game.json")).unwrap();
                let plan = plan_repair(1, &g, None);
                let reorg = repair_reorg_plan(&plan, 1000).unwrap();
                let seq = if from_end { reorg.actions.len() - 1 } else { 3 };
                exec::execute_repair_crashing(&reorg, R1, seq, at).unwrap();
                let jp = journal_dir(&lib).join(format!("{R1}.jsonl"));
                let rep = exec::resume(&jp, 2000, &mut |_| {}).unwrap();
                assert!(rep.failed.is_empty(), "{seq} {at:?} {:?}", rep.failed);
                let m = read_manifest(&g).unwrap().unwrap();
                assert_eq!(m.versions.len(), 1);
                assert_eq!(m.versions[0].folder, "1.00");
                assert!(g.join("1.00/Maman.exe").is_file() && !g.join("Maman.exe").exists());
                assert!(g.join("_attachments/Heartful Maman.rar").is_file());
                assert_eq!(m.playtime_secs, 3600);
                assert_eq!(m.versions[0].playtime_secs, 30);
                let undo = exec::undo(&jp, 3000, &mut |_| {}).unwrap();
                assert!(undo.failed.is_empty(), "{:?}", undo.failed);
                assert!(g.join("Maman.exe").is_file() && !g.join("1.00").exists());
                assert_eq!(
                    fs::read_to_string(g.join("game.json")).unwrap(),
                    before_json
                );
            }
        }
    }

    #[test]
    fn write_rebuilds_game_json_under_the_lock_and_keeps_concurrent_changes() {
        let (_t, _lib, g) = setup();
        let plan = plan_repair(1, &g, None);
        let reorg = repair_reorg_plan(&plan, 1000).unwrap();
        // Between planning and execution someone else changes game.json (play time and a tag).
        let mut m = read_manifest(&g).unwrap().unwrap();
        m.playtime_secs += 500;
        m.tags.push("nieuw".into());
        m.versions[0].playtime_secs += 7;
        fs::write(g.join("game.json"), to_json(&m)).unwrap();
        let rep =
            exec::execute_repair(&reorg, R1, 1000, exec::RunCtl::default(), &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let after = read_manifest(&g).unwrap().unwrap();
        assert_eq!(after.playtime_secs, 4100);
        assert!(after.tags.contains(&"nieuw".to_string()));
        assert_eq!(after.versions.len(), 1);
        assert_eq!(after.versions[0].playtime_secs, 37);
    }
}
