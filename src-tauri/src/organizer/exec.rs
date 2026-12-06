//! Executing, resuming and undoing a reorganization plan, with a journal before every action.
//! Never overwrite, never copy-and-delete: moving goes exclusively via `safe_rename`.

use crate::fsops::{copy_new_file, extended, is_within, safe_rename, same_volume, write_atomic};
use crate::i18n::tr;
use crate::journal::{
    Action, EntryState, Journal, Record, RunEntry, RunState, RunStatus, journal_dir, list_runs,
    load_run,
};
use crate::manifest::{GameManifest, same_user_data, to_json};
use crate::organizer::plan::{PlanProblem, ReorgPlan};
use crate::saves::is_reparse;
use serde::Serialize;
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedAction {
    pub description: String,
    pub error: String,
    /// For a move: source path (it then stays at the old place).
    pub from: Option<PathBuf>,
    /// For a move: target path.
    pub to: Option<PathBuf>,
}

impl FailedAction {
    fn of(a: &Action, error: &str) -> Self {
        let (from, to) = match a {
            Action::Move { from, to } => (Some(from.clone()), Some(to.clone())),
            _ => (None, None),
        };
        FailedAction {
            description: describe(a),
            error: error.to_string(),
            from,
            to,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecReport {
    pub run_id: String,
    pub done: usize,
    pub failed: Vec<FailedAction>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum ExecError {
    Blocked(Vec<PlanProblem>),
    Journal(io::Error),
    AlreadyFinished,
    NotLatest,
    NoSuchRun(String),
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecError::Blocked(p) => write!(
                f,
                "{}",
                tr("exec.blocked", &[("problems", &format!("{p:?}"))])
            ),
            ExecError::Journal(e) => write!(
                f,
                "{}",
                tr("exec.journal_error", &[("error", &e.to_string())])
            ),
            ExecError::AlreadyFinished => write!(f, "{}", tr("exec.already_finished", &[])),
            ExecError::NotLatest => write!(f, "{}", tr("exec.not_latest", &[])),
            ExecError::NoSuchRun(p) => write!(f, "{}", tr("exec.no_such_run", &[("path", p)])),
        }
    }
}

impl std::error::Error for ExecError {}

impl From<io::Error> for ExecError {
    fn from(e: io::Error) -> Self {
        ExecError::Journal(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum CrashPoint {
    AfterIntent,
    AfterAction,
}

type Crash = Option<(usize, CrashPoint)>;

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(extended(p)).is_ok()
}

fn is_dir(p: &Path) -> bool {
    fs::metadata(extended(p)).is_ok_and(|m| m.is_dir())
}

fn describe(a: &Action) -> String {
    match a {
        Action::MkDir { path } => tr("exec.mkdir", &[("path", &path.display().to_string())]),
        Action::Move { from, to } => format!("{} → {}", from.display(), to.display()),
        Action::WriteManifest { path, .. } => tr(
            "exec.write_manifest",
            &[("path", &path.display().to_string())],
        ),
    }
}

/// Execution mode of a run. A merge run ("Map toevoegen") has a marker file
/// next to the journal: then every action refuses a source that is a link (reparse point), and with
/// `copy` every `Move` means "copy the folder tree, leave the source in place" (undo then deletes
/// only our own copy, after a completeness check against the source).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Mode {
    pub merge: bool,
    pub copy: bool,
    /// Repair a loose game folder: a merge run (same source refusals) whose `game.json` is
    /// replaced as a whole (and restored as a whole on undo) instead of
    /// adding/removing versions.
    pub repair: bool,
    /// Rename game folders (`common\<old>` -> `common\<new>`): a merge run (same
    /// source refusals, but without the link check over the whole tree: renaming does not touch the
    /// contents) whose `game.json` changes at most a save-path prefix.
    pub rename: bool,
}

fn mode_path(journal_path: &Path, run_id: &str) -> PathBuf {
    journal_path.with_file_name(format!("{run_id}.merge.json"))
}

/// Reads the mode of a run. A merge run (source == target) MUST have a valid marker file
/// ("move" or "copy"); if it is missing or fails, resume and undo refuse
/// (never guess or treat a copy as a move). Other runs may not have a marker.
fn run_mode(journal_path: &Path, run: &RunState) -> Result<Mode, ExecError> {
    let marker = fs::read_to_string(extended(&mode_path(journal_path, &run.run_id)));
    let is_merge = run.source == run.target;
    match (is_merge, marker) {
        (false, Err(e)) if e.kind() == io::ErrorKind::NotFound => Ok(Mode::default()),
        (true, Ok(t)) if t.trim() == "copy" => Ok(Mode {
            merge: true,
            copy: true,
            repair: false,
            rename: false,
        }),
        (true, Ok(t)) if t.trim() == "move" => Ok(Mode {
            merge: true,
            copy: false,
            repair: false,
            rename: false,
        }),
        (true, Ok(t)) if t.trim() == "repair" => Ok(Mode {
            merge: true,
            copy: false,
            repair: true,
            rename: false,
        }),
        (true, Ok(t)) if t.trim() == "rename" => Ok(Mode {
            merge: true,
            copy: false,
            repair: false,
            rename: true,
        }),
        _ => Err(damaged(tr("exec.damaged_mode", &[]))),
    }
}

/// Label of a merge run for the UI: `move`, `copy`, `repair` or `unknown` (marker missing).
pub fn merge_label(journal_path: &Path, run_id: &str) -> &'static str {
    match fs::read_to_string(extended(&mode_path(journal_path, run_id))) {
        Ok(t) if t.trim() == "copy" => "copy",
        Ok(t) if t.trim() == "move" => "move",
        Ok(t) if t.trim() == "repair" => "repair",
        Ok(t) if t.trim() == "rename" => "rename",
        _ => "unknown",
    }
}

/// Extras for a run: the slot that serializes `game.json` changes, and cancelling.
#[derive(Clone, Copy, Default)]
pub struct RunCtl<'a> {
    pub edit_lock: Option<&'a Mutex<()>>,
    pub cancel: Option<&'a AtomicBool>,
}

/// Name of the temporary folder next to `to` in which a copy is built up.
pub fn staging_of(to: &Path) -> Option<PathBuf> {
    let name = to.file_name()?.to_string_lossy().into_owned();
    Some(to.parent()?.join(format!(".{name}.pgl-copy")))
}

fn link_error(p: &Path) -> io::Error {
    io::Error::other(tr(
        "exec.source_is_link",
        &[("path", &p.display().to_string())],
    ))
}

/// Counts files and bytes of a folder tree; a link or unreadable part is an error.
fn tree_stats(dir: &Path) -> io::Result<(u64, u64)> {
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(extended(&d))? {
            let p = e?.path();
            if is_reparse(&p) {
                return Err(link_error(&p));
            }
            let m = fs::symlink_metadata(extended(&p))?;
            if m.is_dir() {
                stack.push(p);
            } else if m.is_file() {
                files += 1;
                bytes += m.len();
            } else {
                return Err(link_error(&p));
            }
        }
    }
    Ok((files, bytes))
}

struct Copier<'a> {
    sub: &'a mut dyn FnMut(String),
    name: String,
    files: u64,
    bytes: u64,
    total_files: u64,
    total_bytes: u64,
    last: Instant,
}

impl Copier<'_> {
    fn tick(&mut self, force: bool) {
        if force || self.last.elapsed() >= Duration::from_millis(250) {
            self.last = Instant::now();
            (self.sub)(tr(
                "exec.copying",
                &[
                    ("name", &self.name),
                    ("files", &self.files.to_string()),
                    ("total", &self.total_files.to_string()),
                    ("mb", &(self.bytes / 1_000_000).to_string()),
                    ("totalmb", &(self.total_bytes / 1_000_000).to_string()),
                ],
            ));
        }
    }
}

fn copy_into(from: &Path, to: &Path, c: &mut Copier) -> io::Result<()> {
    for e in fs::read_dir(extended(from))? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        // Never follow or copy a link.
        if is_reparse(&src) {
            return Err(link_error(&src));
        }
        let m = fs::symlink_metadata(extended(&src))?;
        if m.is_dir() {
            fs::create_dir(extended(&dst))?;
            copy_into(&src, &dst, c)?;
        } else if m.is_file() {
            copy_new_file(&src, &dst)?;
            c.files += 1;
            c.bytes += m.len();
            c.tick(false);
        } else {
            return Err(link_error(&src));
        }
    }
    Ok(())
}

/// Copies `from` to the new `to` via a temporary folder next to the target (own staging) and
/// then renames that in one step. Never overwrites; the source is left alone.
fn copy_tree(from: &Path, to: &Path, sub: &mut dyn FnMut(String)) -> io::Result<()> {
    if exists(to) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr("exec.target_exists", &[]),
        ));
    }
    if is_reparse(from) {
        return Err(link_error(from));
    }
    let Some(tmp) = staging_of(to) else {
        return Err(io::Error::other(tr("exec.target_parent_missing", &[])));
    };
    if exists(&tmp) {
        // Leftover of an earlier interrupted copy: own staging, may be removed (never via a link).
        if is_reparse(&tmp) {
            return Err(link_error(&tmp));
        }
        fs::remove_dir_all(extended(&tmp))?;
    }
    let result = (|| {
        let want = tree_stats(from)?;
        fs::create_dir(extended(&tmp))?;
        let mut c = Copier {
            sub,
            name: from
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            files: 0,
            bytes: 0,
            total_files: want.0,
            total_bytes: want.1,
            last: Instant::now(),
        };
        c.tick(true);
        copy_into(from, &tmp, &mut c)?;
        if tree_stats(&tmp)? != want {
            return Err(io::Error::other(tr("exec.copy_incomplete", &[])));
        }
        safe_rename(&tmp, to)
    })();
    if result.is_err() && exists(&tmp) && !is_reparse(&tmp) {
        let _ = fs::remove_dir_all(extended(&tmp));
    }
    result
}

/// Same modification time (the copy preserves it; 2 s of slack for file systems with coarser time).
fn same_mtime(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    match (a.modified(), b.modified()) {
        (Ok(x), Ok(y)) => {
            let d = x.duration_since(y).or_else(|_| y.duration_since(x));
            d.is_ok_and(|d| d <= Duration::from_secs(2))
        }
        _ => false,
    }
}

/// Undo of a copy: deletes only our own copy, and only if every file
/// in it is also in the source (with the same size). Otherwise everything stays.
fn delete_copy(from: &Path, to: &Path, warnings: &mut Vec<String>) -> io::Result<()> {
    // Own incomplete staging of an interrupted copy: remove, no comparison needed.
    if let Some(tmp) = staging_of(to)
        && exists(&tmp)
    {
        if is_reparse(&tmp) {
            return Err(link_error(&tmp));
        }
        fs::remove_dir_all(extended(&tmp))?;
        warnings.push(tr(
            "exec.staging_removed",
            &[("path", &tmp.display().to_string())],
        ));
    }
    if !exists(to) {
        return Ok(());
    }
    if is_reparse(to) {
        return Err(link_error(to));
    }
    if !is_dir(from) {
        return Err(io::Error::other(tr("exec.copy_original_missing", &[])));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut stack = vec![(to.to_path_buf(), from.to_path_buf())];
    let changed = || io::Error::other(tr("exec.copy_changed", &[]));
    while let Some((d, o)) = stack.pop() {
        dirs.push(d.clone());
        for e in fs::read_dir(extended(&d))? {
            let e = e?;
            let p = e.path();
            let q = o.join(e.file_name());
            if is_reparse(&p) {
                return Err(link_error(&p));
            }
            let m = fs::symlink_metadata(extended(&p))?;
            let om = fs::symlink_metadata(extended(&q)).map_err(|_| changed())?;
            if m.is_dir() && om.is_dir() {
                stack.push((p, q));
            } else if m.is_file() && om.is_file() && m.len() == om.len() && same_mtime(&m, &om) {
                files.push(p);
            } else {
                return Err(changed());
            }
        }
    }
    // Fully checked: only now delete (the UndoIntent is already in the journal).
    for f in &files {
        fs::remove_file(extended(f))?;
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in &dirs {
        match fs::remove_dir(extended(d)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    warnings.push(tr(
        "exec.copy_removed",
        &[
            ("path", &to.display().to_string()),
            ("files", &files.len().to_string()),
        ],
    ));
    Ok(())
}

fn parse_manifest(t: &str) -> io::Result<GameManifest> {
    serde_json::from_str::<GameManifest>(t)
        .map_err(|e| io::Error::other(tr("exec.manifest_unreadable", &[("error", &e.to_string())])))
}

/// Folder names of the versions that this `WriteManifest` adds (planned, not in `previous`).
fn added_folders(planned: &GameManifest, previous: &Option<String>) -> Vec<String> {
    let prev = previous
        .as_deref()
        .and_then(|t| serde_json::from_str::<GameManifest>(t).ok());
    planned
        .versions
        .iter()
        .filter(|v| {
            prev.as_ref()
                .is_none_or(|p| !p.versions.iter().any(|x| x.folder == v.folder))
        })
        .map(|v| v.folder.clone())
        .collect()
}

/// Merging: re-reads the CURRENT `game.json` and adds only our version(s), so that
/// play time or scraper changes since the start of the run are not lost.
fn merge_write_manifest(
    path: &Path,
    json: &str,
    previous: &Option<String>,
    bad: &[PathBuf],
) -> io::Result<()> {
    let eff = effective_manifest(path, json, previous, bad)?;
    let planned = parse_manifest(&eff)?;
    match fs::read_to_string(extended(path)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && previous.is_none() => {
            write_atomic(path, &eff)
        }
        Err(e) => Err(e),
        Ok(t) => {
            let mut cur = parse_manifest(&t)?;
            if cur.id != planned.id {
                return Err(io::Error::other(tr("exec.manifest_unexpected", &[])));
            }
            let ours = added_folders(&planned, previous);
            let mut changed = false;
            for v in planned.versions.iter().filter(|v| ours.contains(&v.folder)) {
                if !cur.versions.iter().any(|x| x.folder == v.folder) {
                    cur.versions.push(v.clone());
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
            for s in &mut cur.sources {
                s.baseline_version = s.version.clone();
            }
            write_atomic(path, &to_json(&cur))
        }
    }
}

/// Repairing: rebuilds `game.json` under the metadata slot from the CURRENT file (with
/// the one version from the proposal), so that play time or scraper changes since planning
/// are not lost. An already collapsed file (resume) is left alone.
fn repair_write_manifest(
    path: &Path,
    json: &str,
    previous: &Option<String>,
    bad: &[PathBuf],
) -> io::Result<()> {
    let eff = effective_manifest(path, json, previous, bad)?;
    let planned = parse_manifest(&eff)?;
    let Some(version) = planned.versions.first() else {
        return Err(io::Error::other(tr("exec.manifest_unexpected", &[])));
    };
    match fs::read_to_string(extended(path)) {
        Err(e) => Err(e),
        Ok(t) => {
            let cur = parse_manifest(&t)?;
            if cur.id != planned.id {
                return Err(io::Error::other(tr("exec.manifest_unexpected", &[])));
            }
            let new = crate::organizer::repair::collapse_manifest(&cur, version);
            if new == cur {
                return Ok(());
            }
            write_atomic(path, &to_json(&new))
        }
    }
}

/// Undo of `merge_write_manifest`: removes only our version(s) from the current
/// file; if the result equals the old manifest, the old text comes back.
fn undo_merge_manifest(path: &Path, json: &str, previous: &Option<String>) -> io::Result<()> {
    let planned = parse_manifest(json)?;
    match fs::read_to_string(extended(path)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => match previous {
            Some(old) => write_atomic(path, old),
            None => Ok(()),
        },
        Err(e) => Err(e),
        Ok(t) if previous.as_deref() == Some(t.as_str()) => Ok(()),
        Ok(t) => {
            let mut cur = parse_manifest(&t)?;
            if cur.id != planned.id {
                return Err(io::Error::other(tr("exec.manifest_other_game", &[])));
            }
            let ours = added_folders(&planned, previous);
            cur.versions.retain(|v| !ours.contains(&v.folder));
            match previous {
                None if cur.versions.is_empty() => match fs::remove_file(extended(path)) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    r => r,
                },
                None => write_atomic(path, &to_json(&cur)),
                Some(old) if parse_manifest(old).is_ok_and(|p| p == cur) => write_atomic(path, old),
                Some(_) => write_atomic(path, &to_json(&cur)),
            }
        }
    }
}

#[derive(Default)]
struct Fails<'a> {
    ctl: RunCtl<'a>,
    mode: Mode,
    list: Vec<FailedAction>,
    /// Target paths of failed moves and failed folders; manifests do not mention those.
    bad: Vec<PathBuf>,
    warnings: Vec<String>,
}

impl Fails<'_> {
    fn record(&mut self, a: &Action, err: &str) {
        self.list.push(FailedAction::of(a, err));
        match a {
            Action::Move { to, .. } => self.bad.push(to.clone()),
            Action::MkDir { path } => self.bad.push(path.clone()),
            Action::WriteManifest { .. } => {}
        }
    }
}

/// Same game id in both manifests (then the file originates from this run).
fn same_manifest_id(a: &str, b: &str) -> bool {
    let id = |t: &str| {
        serde_json::from_str::<serde_json::Value>(t)
            .ok()
            .and_then(|v| v.get("id").and_then(|i| i.as_str().map(str::to_string)))
    };
    matches!((id(a), id(b)), (Some(x), Some(y)) if x == y)
}

/// The manifest to write, without versions whose move (or folder) failed.
fn effective_manifest(
    path: &Path,
    json: &str,
    previous: &Option<String>,
    bad: &[PathBuf],
) -> io::Result<String> {
    if bad.is_empty() {
        return Ok(json.to_string());
    }
    let mut m = serde_json::from_str::<GameManifest>(json).map_err(|e| {
        io::Error::other(tr("exec.manifest_unreadable", &[("error", &e.to_string())]))
    })?;
    let dir = path.parent().unwrap_or(Path::new(""));
    let (dropped, kept): (Vec<_>, Vec<_>) =
        std::mem::take(&mut m.versions).into_iter().partition(|v| {
            let vd = dir.join(&v.folder);
            bad.iter().any(|b| is_within(&vd, b))
        });
    if dropped.is_empty() {
        return Ok(json.to_string());
    }
    if kept.is_empty() {
        return Err(io::Error::other(tr("exec.skipped_move_failed", &[])));
    }
    if m.default_version.as_ref().is_some_and(|d| {
        dropped
            .iter()
            .any(|v| v.folder == *d || v.version.as_deref() == Some(d.as_str()))
    }) {
        m.default_version = None;
    }
    let dropped_max = dropped.iter().filter_map(|v| v.last_played).max();
    if dropped_max.is_some() && m.last_played == dropped_max {
        // Never lower than what the existing manifest already had at game level.
        let floor = previous
            .as_deref()
            .and_then(|t| serde_json::from_str::<GameManifest>(t).ok())
            .and_then(|p| p.last_played);
        m.last_played = kept.iter().filter_map(|v| v.last_played).max().max(floor);
    }
    m.versions = kept;
    Ok(to_json(&m))
}

/// Path for a set-aside game.json: `<run_id>.<seq>.game.json.bak` next to the journal.
fn bak_path(journal_path: &Path, seq: usize) -> PathBuf {
    let stem = journal_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    journal_path.with_file_name(format!("{stem}.{seq}.game.json.bak"))
}

/// Existing backups of this run (a crash after setting aside must not lose the notice).
fn bak_warnings(journal_path: &Path, run_id: &str) -> Vec<String> {
    let Some(dir) = journal_path.parent() else {
        return Vec::new();
    };
    let prefix = format!("{run_id}.");
    let mut v: Vec<PathBuf> = fs::read_dir(extended(dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|d| d.path())
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with(&prefix) && n.contains(".game.json.bak")
            })
        })
        .collect();
    v.sort();
    v.iter()
        .map(|p| {
            tr(
                "exec.backup_of_changed",
                &[(
                    "path",
                    &dir.join(p.file_name().unwrap_or_default())
                        .display()
                        .to_string(),
                )],
            )
        })
        .collect()
}

/// Moves `path` to `bak` (or `bak.1`, `bak.2`, ... if that exists); never overwrites.
fn move_aside(path: &Path, bak: &Path) -> io::Result<PathBuf> {
    let mut dest = bak.to_path_buf();
    let base = bak
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut n = 0;
    while exists(&dest) {
        n += 1;
        dest = bak.with_file_name(format!("{base}.{n}"));
    }
    safe_rename(path, &dest)?;
    Ok(dest)
}

fn perform(
    a: &Action,
    previous: &Option<String>,
    bad: &[PathBuf],
    bak: &Path,
    warnings: &mut Vec<String>,
) -> io::Result<()> {
    match a {
        Action::MkDir { path } => fs::create_dir(extended(path)),
        Action::Move { from, to } => safe_rename(from, to),
        Action::WriteManifest { path, json } => {
            let eff = effective_manifest(path, json, previous, bad)?;
            let aside = |warnings: &mut Vec<String>| -> io::Result<()> {
                let dest = move_aside(path, bak)?;
                warnings.push(tr(
                    "exec.changed_copy_kept",
                    &[
                        ("path", &path.display().to_string()),
                        ("copy", &dest.display().to_string()),
                    ],
                ));
                Ok(())
            };
            match fs::read_to_string(extended(path)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
                Ok(t)
                    if t == *json
                        || t == eff
                        || previous.as_deref() == Some(t.as_str())
                        || same_user_data(&t, json)
                        || same_user_data(&t, &eff) => {}
                // Changed after our own write or after the Intent (e.g. by the launcher): secure it first.
                Ok(t) if previous.is_some() || same_manifest_id(&t, json) => aside(warnings)?,
                Ok(_) => {
                    return Err(io::Error::other(tr("exec.manifest_unexpected", &[])));
                }
            }
            write_atomic(path, &eff)
        }
    }
}

/// Executes one action with a journal. `known_prev` = `None`: no Intent for this seq yet, it
/// is written now. `Some(previous)`: the existing Intent (with its `previous`) stays valid;
/// no second Intent is written and the file is not read again.
/// Returns `true` if a test crash was simulated.
fn run_action(
    j: &mut Journal,
    seq: usize,
    action: &Action,
    known_prev: Option<&Option<String>>,
    crash: Crash,
    fails: &mut Fails<'_>,
    sub: &mut dyn FnMut(String),
) -> io::Result<bool> {
    // Serializes `game.json` changes with the scrapers (the slot is only used when merging).
    let edit_lock = fails.ctl.edit_lock;
    let _edit = edit_lock
        .filter(|_| matches!(action, Action::WriteManifest { .. }))
        .map(|m| m.lock().unwrap_or_else(|p| p.into_inner()));
    let mut noop = false;
    let mut pre_err: Option<String> = None;
    let mut previous: Option<String> = known_prev.cloned().flatten();
    if known_prev.is_none() {
        match action {
            Action::MkDir { path } => noop = is_dir(path),
            Action::WriteManifest { path, .. } => match fs::read_to_string(extended(path)) {
                Ok(t) => previous = Some(t),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    pre_err = Some(tr(
                        "exec.manifest_unreadable_kept",
                        &[("error", &e.to_string())],
                    ))
                }
            },
            Action::Move { .. } => {}
        }
        j.append(&Record::Intent {
            seq,
            action: action.clone(),
            previous: previous.clone(),
        })?;
    }
    if crash == Some((seq, CrashPoint::AfterIntent)) {
        return Ok(true);
    }
    if pre_err.is_none()
        && fails.mode.merge
        && let Action::Move { from, .. } = action
    {
        // No link as source or anywhere in the tree (when copying, `copy_tree` checks that itself).
        if is_reparse(from) {
            pre_err = Some(link_error(from).to_string());
        } else if !fails.mode.copy
            && !fails.mode.rename
            && is_dir(from)
            && let Err(e) = tree_stats(from)
        {
            pre_err = Some(e.to_string());
        }
    }
    let r = match pre_err {
        Some(m) => Err(io::Error::other(m)),
        None if noop => Ok(()),
        None if fails.mode.copy && matches!(action, Action::Move { .. }) => match action {
            Action::Move { from, to } => copy_tree(from, to, sub),
            _ => Ok(()),
        },
        None if fails.mode.rename && matches!(action, Action::WriteManifest { .. }) => match action
        {
            Action::WriteManifest { path, json } => {
                crate::organizer::rename::write_manifest(path, json, &previous)
            }
            _ => Ok(()),
        },
        None if fails.mode.merge
            && !fails.mode.repair
            && matches!(action, Action::WriteManifest { .. }) =>
        {
            match action {
                Action::WriteManifest { path, json } => {
                    merge_write_manifest(path, json, &previous, &fails.bad)
                }
                _ => Ok(()),
            }
        }
        None if fails.mode.repair && matches!(action, Action::WriteManifest { .. }) => match action
        {
            Action::WriteManifest { path, json } => {
                repair_write_manifest(path, json, &previous, &fails.bad)
            }
            _ => Ok(()),
        },
        None => perform(
            action,
            &previous,
            &fails.bad,
            &bak_path(j.path(), seq),
            &mut fails.warnings,
        ),
    };
    if r.is_ok() && crash == Some((seq, CrashPoint::AfterAction)) {
        return Ok(true);
    }
    match r {
        Ok(()) => j.append(&Record::Done { seq, noop })?,
        Err(e) => {
            j.append(&Record::Failed {
                seq,
                error: e.to_string(),
            })?;
            fails.record(action, &e.to_string());
        }
    }
    Ok(false)
}

pub(crate) enum Outcome {
    Redo,
    Done,
    Fail(String),
}

pub(crate) fn reconcile_pending(e: &RunEntry) -> Outcome {
    reconcile_mode(e, Mode::default())
}

fn reconcile_mode(e: &RunEntry, mode: Mode) -> Outcome {
    match &e.action {
        // A copy is only complete once the target exists (after the rename).
        Action::Move { from, to } if mode.copy => match (exists(from), exists(to)) {
            (_, true) => Outcome::Done,
            (true, false) => Outcome::Redo,
            (false, false) => Outcome::Fail(tr("exec.source_missing", &[])),
        },
        Action::MkDir { path } => {
            if is_dir(path) {
                Outcome::Done
            } else {
                Outcome::Redo
            }
        }
        Action::Move { from, to } => match (exists(from), exists(to)) {
            (true, false) => Outcome::Redo,
            (false, true) => Outcome::Done,
            (true, true) => Outcome::Fail(tr("exec.both_exist", &[])),
            (false, false) => Outcome::Fail(tr("exec.both_missing", &[])),
        },
        Action::WriteManifest { .. } => Outcome::Redo,
    }
}

fn damaged(why: String) -> ExecError {
    ExecError::Journal(io::Error::new(
        io::ErrorKind::InvalidData,
        tr("exec.damaged", &[("why", &why)]),
    ))
}

/// Loads a run and refuses damaged journals: never guess.
fn load_checked(path: &Path) -> Result<RunState, ExecError> {
    let run = match load_run(path) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(ExecError::NoSuchRun(path.display().to_string()));
        }
        Err(e) => return Err(ExecError::Journal(e)),
    };
    if run.unreadable {
        return Err(damaged(tr("exec.damaged_unreadable", &[])));
    }
    if run.corrupt_lines > 0 {
        return Err(damaged(tr(
            "exec.damaged_bad_lines",
            &[("n", &run.corrupt_lines.to_string())],
        )));
    }
    if !run.orphan_records.is_empty() {
        return Err(damaged(tr(
            "exec.damaged_orphans",
            &[("n", &run.orphan_records.len().to_string())],
        )));
    }
    if !run.conflicting_intents.is_empty() {
        return Err(damaged(tr(
            "exec.damaged_conflicts",
            &[("n", &run.conflicting_intents.len().to_string())],
        )));
    }
    if run.summary().corrupt {
        return Err(damaged(tr("exec.damaged_summary", &[])));
    }
    Ok(run)
}

fn plan_path(journal_path: &Path, run_id: &str) -> PathBuf {
    journal_path.with_file_name(format!("{run_id}.plan.json"))
}

fn links_path(journal_path: &Path, run_id: &str) -> PathBuf {
    journal_path.with_file_name(format!("{run_id}.links.json"))
}

fn skipped_msg() -> String {
    tr("exec.skipped_linked", &[])
}

/// Is this an archive move for which all linked versions failed?
fn archive_blocked(links: &[(usize, Vec<usize>)], seq: usize, failed: &HashSet<usize>) -> bool {
    links
        .iter()
        .find(|(a, _)| *a == seq)
        .is_some_and(|(_, needs)| !needs.is_empty() && needs.iter().all(|n| failed.contains(n)))
}

pub fn execute(
    plan: &ReorgPlan,
    run_id: &str,
    now: i64,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    execute_inner(
        plan,
        run_id,
        now,
        progress,
        None,
        Mode::default(),
        RunCtl::default(),
    )
    .map(|r| r.expect("geen crash"))
}

/// Executes a merge plan ("Map toevoegen"): `plan.source` and `plan.target` are both the
/// library (so journal, undo and the list of earlier runs just work along);
/// the actions are `Move` (same drive) or, with `copy`, copies that leave the source in place.
pub fn execute_merge(
    plan: &ReorgPlan,
    copy: bool,
    run_id: &str,
    now: i64,
    ctl: RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let mode = Mode {
        merge: true,
        copy,
        repair: false,
        rename: false,
    };
    execute_inner(plan, run_id, now, progress, None, mode, ctl).map(|r| r.expect("geen crash"))
}

/// Executes a repair plan ("Repareren" of a loose game folder): a move run in
/// merge mode (source == target == library) whose `game.json` is replaced as a whole.
pub fn execute_repair(
    plan: &ReorgPlan,
    run_id: &str,
    now: i64,
    ctl: RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let mode = Mode {
        merge: true,
        copy: false,
        repair: true,
        rename: false,
    };
    execute_inner(plan, run_id, now, progress, None, mode, ctl).map(|r| r.expect("geen crash"))
}

/// Executes a rename plan ("Mappen hernoemen"): a move run in merge mode
/// (source == target == library) with `Move` actions inside `common` and at most one
/// `WriteManifest` that updates a save-path prefix.
pub fn execute_rename(
    plan: &ReorgPlan,
    run_id: &str,
    now: i64,
    ctl: RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let mode = Mode {
        merge: true,
        copy: false,
        repair: false,
        rename: true,
    };
    execute_inner(plan, run_id, now, progress, None, mode, ctl).map(|r| r.expect("geen crash"))
}

fn execute_inner(
    plan: &ReorgPlan,
    run_id: &str,
    now: i64,
    progress: &mut dyn FnMut(Progress),
    crash: Crash,
    mode: Mode,
    ctl: RunCtl<'_>,
) -> Result<Option<ExecReport>, ExecError> {
    if plan.blocked() {
        return Err(ExecError::Blocked(plan.problems.clone()));
    }
    match same_volume(&plan.source, &plan.target) {
        Ok(true) => {}
        Ok(false) => return Err(ExecError::Blocked(vec![PlanProblem::DifferentVolume])),
        Err(e) => {
            return Err(ExecError::Blocked(vec![PlanProblem::Unreadable(tr(
                "exec.disk_check_failed",
                &[("error", &e.to_string())],
            ))]));
        }
    }
    let jdir = journal_dir(&plan.target);
    fs::create_dir_all(extended(&jdir))?;
    // Journal first (create_new): an existing run id can thus never overwrite a plan.json.
    let mut j = Journal::create(&jdir, run_id)?;
    let plan_json = serde_json::to_string(&plan.actions).map_err(io::Error::other)?;
    write_atomic(&jdir.join(format!("{run_id}.plan.json")), &plan_json)?;
    let links_json = serde_json::to_string(&plan.archive_links).map_err(io::Error::other)?;
    write_atomic(&links_path(j.path(), run_id), &links_json)?;
    if mode.merge {
        write_atomic(
            &mode_path(j.path(), run_id),
            if mode.repair {
                "repair"
            } else if mode.rename {
                "rename"
            } else if mode.copy {
                "copy"
            } else {
                "move"
            },
        )?;
    }
    let total = plan.actions.len();
    j.append(&Record::Begin {
        run_id: run_id.to_string(),
        source: plan.source.clone(),
        target: plan.target.clone(),
        started_at: now,
        total,
    })?;
    let mut fails = Fails {
        ctl,
        mode,
        ..Default::default()
    };
    let mut failed_seqs: HashSet<usize> = HashSet::new();
    for (seq, action) in plan.actions.iter().enumerate() {
        let before = fails.list.len();
        if archive_blocked(&plan.archive_links, seq, &failed_seqs) {
            j.append(&Record::Intent {
                seq,
                action: action.clone(),
                previous: None,
            })?;
            j.append(&Record::Failed {
                seq,
                error: skipped_msg(),
            })?;
            fails.record(action, &skipped_msg());
        } else {
            let mut sub = |text: String| {
                progress(Progress {
                    done: seq,
                    total,
                    current: text,
                })
            };
            if run_action(&mut j, seq, action, None, crash, &mut fails, &mut sub)? {
                return Ok(None);
            }
        }
        if fails.list.len() > before {
            failed_seqs.insert(seq);
        }
        progress(Progress {
            done: seq + 1,
            total,
            current: describe(action),
        });
        // Cancelling is possible after every complete item (after its `WriteManifest`); the run then stays
        // unfinished and continues via resume or undo.
        if mode.merge
            && matches!(action, Action::WriteManifest { .. })
            && seq + 1 < total
            && ctl.cancel.is_some_and(|c| c.load(Ordering::SeqCst))
        {
            fails.warnings.push(tr("exec.cancelled", &[]));
            return Ok(Some(ExecReport {
                run_id: run_id.to_string(),
                done: seq + 1 - fails.list.len(),
                failed: fails.list,
                warnings: fails.warnings,
            }));
        }
    }
    j.append(&Record::End { finished_at: now })?;
    Ok(Some(ExecReport {
        run_id: run_id.to_string(),
        done: total - fails.list.len(),
        failed: fails.list,
        warnings: fails.warnings,
    }))
}

pub fn resume(
    journal_path: &Path,
    now: i64,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let run = load_checked(journal_path)?;
    if run.ended || run.undo_started || run.undo_ended {
        return Err(ExecError::AlreadyFinished);
    }
    let total = run.total;
    let text = fs::read_to_string(extended(&plan_path(journal_path, &run.run_id)))?;
    let planned: Vec<Action> =
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if planned.len() != total {
        return Err(damaged(tr("exec.damaged_plan_mismatch", &[])));
    }
    if run
        .entries
        .iter()
        .any(|e| planned.get(e.seq) != Some(&e.action))
    {
        return Err(damaged(tr("exec.damaged_journal_differs", &[])));
    }
    // Archive links (missing for old runs: then no skip rule).
    let links: Vec<(usize, Vec<usize>)> =
        match fs::read_to_string(extended(&links_path(journal_path, &run.run_id))) {
            Ok(t) => serde_json::from_str(&t)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
    let mut failed_seqs: HashSet<usize> = run
        .entries
        .iter()
        .filter(|e| matches!(e.state, EntryState::Failed(_)))
        .map(|e| e.seq)
        .collect();
    let have: HashSet<usize> = run.entries.iter().map(|e| e.seq).collect();
    let missing: Vec<usize> = (0..total).filter(|s| !have.contains(s)).collect();
    let mut j = Journal::open_append(journal_path)?;
    let mode = run_mode(journal_path, &run)?;
    let mut fails = Fails {
        mode,
        warnings: bak_warnings(journal_path, &run.run_id),
        ..Default::default()
    };
    let mut finished = run
        .entries
        .iter()
        .filter(|e| !matches!(e.state, EntryState::Pending))
        .count();
    // Earlier failures first, so that manifests do not mention those versions.
    for e in &run.entries {
        if let EntryState::Failed(err) = &e.state {
            fails.record(&e.action, err);
        }
    }
    for e in &run.entries {
        if e.state != EntryState::Pending {
            continue;
        }
        let before = fails.list.len();
        match reconcile_mode(e, mode) {
            Outcome::Redo if archive_blocked(&links, e.seq, &failed_seqs) => {
                j.append(&Record::Failed {
                    seq: e.seq,
                    error: skipped_msg(),
                })?;
                fails.record(&e.action, &skipped_msg());
            }
            // An existing Intent (with `previous`) stays valid; no second Intent, do not read again.
            Outcome::Redo => {
                let mut sub = |text: String| {
                    progress(Progress {
                        done: finished,
                        total,
                        current: text,
                    })
                };
                run_action(
                    &mut j,
                    e.seq,
                    &e.action,
                    Some(&e.previous),
                    None,
                    &mut fails,
                    &mut sub,
                )?;
            }
            Outcome::Done => j.append(&Record::Done {
                seq: e.seq,
                // A folder that is already there: conservatively a no-op (undo leaves it).
                noop: matches!(e.action, Action::MkDir { .. }),
            })?,
            Outcome::Fail(msg) => {
                j.append(&Record::Failed {
                    seq: e.seq,
                    error: msg.clone(),
                })?;
                fails.record(&e.action, &msg);
            }
        }
        if fails.list.len() > before {
            failed_seqs.insert(e.seq);
        }
        finished += 1;
        progress(Progress {
            done: finished,
            total,
            current: describe(&e.action),
        });
    }
    for seq in missing {
        let action = &planned[seq];
        let before = fails.list.len();
        if archive_blocked(&links, seq, &failed_seqs) {
            j.append(&Record::Intent {
                seq,
                action: action.clone(),
                previous: None,
            })?;
            j.append(&Record::Failed {
                seq,
                error: skipped_msg(),
            })?;
            fails.record(action, &skipped_msg());
        } else {
            let mut sub = |text: String| {
                progress(Progress {
                    done: finished,
                    total,
                    current: text,
                })
            };
            run_action(&mut j, seq, action, None, None, &mut fails, &mut sub)?;
        }
        if fails.list.len() > before {
            failed_seqs.insert(seq);
        }
        finished += 1;
        progress(Progress {
            done: finished,
            total,
            current: describe(action),
        });
    }
    j.append(&Record::End { finished_at: now })?;
    Ok(ExecReport {
        run_id: run.run_id,
        done: total - fails.list.len(),
        failed: fails.list,
        warnings: fails.warnings,
    })
}

/// Closes a run that can no longer be resumed or undone because its mode
/// (move/copy) is missing or damaged. Writes only a journal line; nothing
/// changes on disk. A healthy run refuses this (resume or undo it).
pub fn abandon(journal_path: &Path, now: i64) -> Result<(), ExecError> {
    let run = load_checked(journal_path)?;
    if run.ended || run.undo_started || run.undo_ended || run.abandoned {
        return Err(ExecError::AlreadyFinished);
    }
    if run_mode(journal_path, &run).is_ok() {
        return Err(ExecError::Journal(io::Error::other(tr(
            "exec.abandon_not_needed",
            &[],
        ))));
    }
    let mut j = Journal::open_append(journal_path)?;
    j.append(&Record::Abandoned { at: now })?;
    Ok(())
}

pub fn undo(
    journal_path: &Path,
    now: i64,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    undo_inner(journal_path, now, progress, None).map(|r| r.expect("geen crash"))
}

fn undo_inner(
    journal_path: &Path,
    now: i64,
    progress: &mut dyn FnMut(Progress),
    crash: Crash,
) -> Result<Option<ExecReport>, ExecError> {
    let run = load_checked(journal_path)?;
    let dir = journal_path.parent().unwrap_or(Path::new(""));
    let runs = list_runs(dir)?;
    let finished = |r: &RunState| {
        matches!(
            r.status(),
            RunStatus::Undone | RunStatus::UndoneWithErrors | RunStatus::Abandoned
        )
    };
    // Unreadable placeholders (crash between create and Begin) do not count.
    let candidate = runs.iter().position(|r| !r.unreadable && !finished(r));
    let me = runs.iter().position(|r| r.run_id == run.run_id);
    let allowed = match (me, candidate) {
        (Some(m), Some(c)) if m == c => true,
        // A run whose undo ended with errors may be retried, as long as there is no
        // newer unfinished run.
        (Some(m), c) => run.status() == RunStatus::UndoneWithErrors && c.is_none_or(|c| m < c),
        _ => false,
    };
    if !allowed {
        return Err(ExecError::NotLatest);
    }
    let mode = run_mode(journal_path, &run)?;
    let in_todo = |e: &RunEntry| match &e.state {
        EntryState::Done { noop: false } | EntryState::UndoPending | EntryState::UndoFailed(_) => {
            true
        }
        // Crash during execution: only roll back what demonstrably happened.
        EntryState::Pending => match &e.action {
            Action::Move { from: _, to } if mode.copy => {
                matches!(reconcile_mode(e, mode), Outcome::Done)
                    || staging_of(to).is_some_and(|t| exists(&t))
            }
            Action::Move { .. } => matches!(reconcile_mode(e, mode), Outcome::Done),
            Action::WriteManifest { .. } => true,
            // A merge run creates the empty game folder itself: clean up if it is empty.
            Action::MkDir { .. } => mode.merge,
        },
        _ => false,
    };
    let todo: Vec<&RunEntry> = run.entries.iter().rev().filter(|e| in_todo(e)).collect();
    let total = todo.len();
    let mut j = Journal::open_append(journal_path)?;
    let mut report = ExecReport {
        run_id: run.run_id.clone(),
        done: 0,
        failed: Vec::new(),
        warnings: bak_warnings(journal_path, &run.run_id),
    };
    let mut undo_fails = Fails::default();
    for e in &run.entries {
        if let EntryState::Failed(err) = &e.state {
            undo_fails.record(&e.action, err);
        }
    }
    let undo_bad = undo_fails.bad;
    // Unfinished steps that are not rolled back are closed only AFTER the first UndoIntent
    // (or after UndoEnd if there is nothing to roll back): that way a crash here can never let a run
    // resume that the user wanted to undo.
    let pending: Vec<&RunEntry> = run
        .entries
        .iter()
        .filter(|e| e.state == EntryState::Pending && !in_todo(e))
        .collect();
    fn close_pending(
        j: &mut Journal,
        pending: &[&RunEntry],
        warnings: &mut Vec<String>,
    ) -> io::Result<()> {
        for e in pending {
            let msg = tr("exec.interrupted", &[]);
            j.append(&Record::Failed {
                seq: e.seq,
                error: msg.clone(),
            })?;
            warnings.push(format!("{}: {msg}", describe(&e.action)));
        }
        Ok(())
    }
    let mut closed = false;
    for (i, e) in todo.iter().enumerate() {
        if e.state != EntryState::UndoPending {
            j.append(&Record::UndoIntent { seq: e.seq })?;
        }
        if crash == Some((e.seq, CrashPoint::AfterIntent)) {
            return Ok(None);
        }
        if !closed {
            close_pending(&mut j, &pending, &mut report.warnings)?;
            closed = true;
        }
        let r: io::Result<()> = match &e.action {
            Action::Move { from, to } if mode.copy => delete_copy(from, to, &mut report.warnings),
            Action::Move { from, to } => match (exists(from), exists(to)) {
                (false, true) => safe_rename(to, from),
                (true, false) => Ok(()),
                _ => Err(io::Error::other(tr("exec.state_unclear", &[]))),
            },
            Action::MkDir { path } => match fs::remove_dir(extended(path)) {
                Ok(()) => Ok(()),
                Err(x) if x.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(x) if x.kind() == io::ErrorKind::DirectoryNotEmpty => {
                    report.warnings.push(tr(
                        "exec.not_empty",
                        &[("path", &path.display().to_string())],
                    ));
                    Ok(())
                }
                Err(x) => Err(x),
            },
            Action::WriteManifest { path, json } if mode.rename => {
                crate::organizer::rename::undo_manifest(path, json, &e.previous)
            }
            Action::WriteManifest { path, json } if mode.merge && !mode.repair => {
                undo_merge_manifest(path, json, &e.previous)
            }
            Action::WriteManifest { path, json } => {
                let bak = bak_path(journal_path, e.seq);
                // Our own (possibly filtered) manifest also counts as "ours".
                let eff = effective_manifest(path, json, &e.previous, &undo_bad).ok();
                let ours = |t: &str| {
                    t == json.as_str()
                        || eff.as_deref() == Some(t)
                        || same_user_data(t, json)
                        || eff.as_deref().is_some_and(|e| same_user_data(t, e))
                };
                let aside = |warnings: &mut Vec<String>| -> io::Result<()> {
                    let dest = move_aside(path, &bak)?;
                    warnings.push(tr(
                        "exec.changed_copy_kept",
                        &[
                            ("path", &path.display().to_string()),
                            ("copy", &dest.display().to_string()),
                        ],
                    ));
                    Ok(())
                };
                match (fs::read_to_string(extended(path)), &e.previous) {
                    (Err(x), Some(old)) if x.kind() == io::ErrorKind::NotFound => {
                        write_atomic(path, old)
                    }
                    (Err(x), None) if x.kind() == io::ErrorKind::NotFound => Ok(()),
                    (Err(x), _) => Err(x),
                    // Already restored (crash after the write).
                    (Ok(t), Some(old)) if t == *old => Ok(()),
                    (Ok(t), Some(old)) if ours(&t) => write_atomic(path, old),
                    (Ok(_), Some(old)) => {
                        // Changed after our write: secure it first, then restore.
                        aside(&mut report.warnings).and_then(|()| write_atomic(path, old))
                    }
                    (Ok(t), None) if ours(&t) => match fs::remove_file(extended(path)) {
                        Err(x) if x.kind() == io::ErrorKind::NotFound => Ok(()),
                        r => r,
                    },
                    // Same game but changed (e.g. by the launcher): set aside, do not delete.
                    (Ok(t), None) if same_manifest_id(&t, json) => aside(&mut report.warnings),
                    (Ok(_), None) => Err(io::Error::other(tr("exec.manifest_other_game", &[]))),
                }
            }
        };
        if r.is_ok() && crash == Some((e.seq, CrashPoint::AfterAction)) {
            return Ok(None);
        }
        match r {
            Ok(()) => {
                j.append(&Record::Undone { seq: e.seq })?;
                report.done += 1;
            }
            Err(x) => {
                j.append(&Record::UndoFailed {
                    seq: e.seq,
                    error: x.to_string(),
                })?;
                report
                    .failed
                    .push(FailedAction::of(&e.action, &x.to_string()));
            }
        }
        progress(Progress {
            done: i + 1,
            total,
            current: describe(&e.action),
        });
    }
    // With failed steps no UndoEnd: status `UndoneWithErrors`, retrying is possible.
    if report.failed.is_empty() {
        j.append(&Record::UndoEnd { finished_at: now })?;
    }
    if !closed {
        close_pending(&mut j, &pending, &mut report.warnings)?;
    }
    Ok(Some(report))
}

/// Read-only check: simulates created folders and moves in order.
pub fn dry_run(plan: &ReorgPlan) -> Vec<FailedAction> {
    dry_run_mode(plan, Mode::default())
}

/// Read-only check of a merge plan (see `execute_merge`).
pub fn dry_run_merge(plan: &ReorgPlan, copy: bool) -> Vec<FailedAction> {
    dry_run_mode(
        plan,
        Mode {
            merge: true,
            copy,
            repair: false,
            rename: false,
        },
    )
}

/// Read-only check of a repair plan (see `execute_repair`).
pub fn dry_run_repair(plan: &ReorgPlan) -> Vec<FailedAction> {
    dry_run_mode(
        plan,
        Mode {
            merge: true,
            copy: false,
            repair: true,
            rename: false,
        },
    )
}

/// Read-only check of a rename plan (see `execute_rename`).
pub fn dry_run_rename(plan: &ReorgPlan) -> Vec<FailedAction> {
    dry_run_mode(
        plan,
        Mode {
            merge: true,
            copy: false,
            repair: false,
            rename: true,
        },
    )
}

fn dry_run_mode(plan: &ReorgPlan, mode: Mode) -> Vec<FailedAction> {
    let key = |p: &Path| extended(p).to_string_lossy().to_lowercase();
    let mut created: HashSet<String> = HashSet::new();
    let mut gone: HashSet<String> = HashSet::new();
    // The target folder itself is created on execution (journal folder).
    created.insert(key(&plan.target));
    let present = |created: &HashSet<String>, gone: &HashSet<String>, p: &Path| {
        let k = key(p);
        created.contains(&k) || (!gone.contains(&k) && exists(p))
    };
    let mut out = Vec::new();
    for a in &plan.actions {
        let mut err: Option<String> = None;
        let parent_ok = |created: &HashSet<String>, gone: &HashSet<String>, p: &Path| {
            p.parent().is_none_or(|par| present(created, gone, par))
        };
        match a {
            Action::MkDir { path } => {
                if !present(&created, &gone, path) {
                    if parent_ok(&created, &gone, path) {
                        created.insert(key(path));
                    } else {
                        err = Some(tr("exec.parent_missing", &[]));
                    }
                }
            }
            Action::Move { from, to } => {
                if !present(&created, &gone, from) {
                    err = Some(tr("exec.source_missing", &[]));
                } else if mode.merge && is_reparse(from) {
                    err = Some(link_error(from).to_string());
                } else if present(&created, &gone, to) {
                    err = Some(tr("exec.target_exists", &[]));
                } else if !parent_ok(&created, &gone, to) {
                    err = Some(tr("exec.target_parent_missing", &[]));
                } else {
                    if !mode.copy {
                        gone.insert(key(from));
                    }
                    created.insert(key(to));
                }
            }
            Action::WriteManifest { path, .. } => {
                if !parent_ok(&created, &gone, path) {
                    err = Some(tr("exec.parent_missing", &[]));
                }
            }
        }
        if let Some(error) = err {
            out.push(FailedAction::of(a, &error));
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn execute_crashing(
    plan: &ReorgPlan,
    run_id: &str,
    seq: usize,
    at: CrashPoint,
) -> Result<(), ExecError> {
    execute_inner(
        plan,
        run_id,
        0,
        &mut |_| {},
        Some((seq, at)),
        Mode::default(),
        RunCtl::default(),
    )
    .map(|_| ())
}

#[cfg(test)]
pub(crate) fn execute_merge_crashing(
    plan: &ReorgPlan,
    copy: bool,
    run_id: &str,
    seq: usize,
    at: CrashPoint,
) -> Result<(), ExecError> {
    let mode = Mode {
        merge: true,
        copy,
        repair: false,
        rename: false,
    };
    execute_inner(
        plan,
        run_id,
        0,
        &mut |_| {},
        Some((seq, at)),
        mode,
        RunCtl::default(),
    )
    .map(|_| ())
}

#[cfg(test)]
pub(crate) fn execute_repair_crashing(
    plan: &ReorgPlan,
    run_id: &str,
    seq: usize,
    at: CrashPoint,
) -> Result<(), ExecError> {
    let mode = Mode {
        merge: true,
        copy: false,
        repair: true,
        rename: false,
    };
    execute_inner(
        plan,
        run_id,
        0,
        &mut |_| {},
        Some((seq, at)),
        mode,
        RunCtl::default(),
    )
    .map(|_| ())
}

#[cfg(test)]
pub(crate) fn undo_crashing(
    journal_path: &Path,
    seq: usize,
    at: CrashPoint,
) -> Result<(), ExecError> {
    undo_inner(journal_path, 0, &mut |_| {}, Some((seq, at))).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::make_messy_library;
    use crate::journal::{read_records, replay};
    use crate::manifest::{GameManifest, MANIFEST_SCHEMA, PriorIndex, to_json};
    use crate::organizer::plan::{PlanOverrides, plan_reorganization};
    use std::fs;

    const TODAY: &str = "2026-11-30";
    const R1: &str = "20261130-100000-aaaa";
    const R2: &str = "20261130-110000-bbbb";

    struct Env {
        _d: tempfile::TempDir,
        src: PathBuf,
        t: PathBuf,
    }

    fn messy() -> Env {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        make_messy_library(&src);
        let t = d.path().join("T");
        Env { _d: d, src, t }
    }

    fn plan_for(src: &Path, t: &Path) -> ReorgPlan {
        let p = plan_reorganization(
            src,
            t,
            &PriorIndex::new(),
            &PlanOverrides::default(),
            "ME",
            TODAY,
            100,
        );
        assert!(p.problems.is_empty(), "{:?}", p.problems);
        p
    }

    fn jpath(e: &Env, id: &str) -> PathBuf {
        journal_dir(&e.t).join(format!("{id}.jsonl"))
    }

    fn snapshot(dir: &Path) -> Vec<(String, String)> {
        fn go(base: &Path, d: &Path, out: &mut Vec<(String, String)>) {
            if let Ok(rd) = fs::read_dir(d) {
                for e in rd.flatten() {
                    let p = e.path();
                    let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                    if p.is_dir() {
                        out.push((rel, "<dir>".into()));
                        go(base, &p, out);
                    } else {
                        out.push((rel, fs::read_to_string(&p).unwrap_or_default()));
                    }
                }
            }
        }
        let mut v = Vec::new();
        go(dir, dir, &mut v);
        v.sort();
        v
    }

    /// Like `snapshot`, but without the contents of `game.json` (contains random ids).
    fn shape(dir: &Path) -> Vec<(String, String)> {
        snapshot(dir)
            .into_iter()
            .map(|(p, c)| {
                if p.ends_with("game.json") {
                    (p, String::new())
                } else {
                    (p, c)
                }
            })
            .collect()
    }

    fn run(e: &Env, id: &str) -> ExecReport {
        let p = plan_for(&e.src, &e.t);
        execute(&p, id, 5, &mut |_| {}).unwrap()
    }

    fn status(e: &Env, id: &str) -> RunStatus {
        load_run(&jpath(e, id)).unwrap().status()
    }

    fn third_move(p: &ReorgPlan) -> usize {
        p.actions
            .iter()
            .enumerate()
            .filter(|(_, a)| matches!(a, Action::Move { .. }))
            .nth(2)
            .unwrap()
            .0
    }

    #[test]
    fn execute_messy_library() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        let mut last = None;
        let rep = execute(&p, R1, 5, &mut |pr| last = Some(pr)).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        for a in &p.actions {
            if let Action::Move { from, to } = a {
                assert!(to.exists(), "{}", to.display());
                assert!(!from.exists(), "{}", from.display());
            }
        }
        let c = e.t.join("common");
        let read = |p: PathBuf| fs::read_to_string(p).unwrap();
        assert_eq!(
            read(c.join(r"Summertime\2\game\saves\2-1-LT1.save")),
            "Summertime V2/game/saves/2-1-LT1.save"
        );
        assert_eq!(
            read(c.join(r"Summertime\2\game\extras.zip")),
            "Summertime V2/game/extras.zip"
        );
        assert_eq!(
            read(c.join(r"Case Files ~The Wife~\Case Files ~The Wife~\Save01.rvdata2")),
            "Case Files ~The Wife~/Save01.rvdata2"
        );
        assert_eq!(
            read(c.join(
                r"Satani Kasumi cant Live Without You\1.12\RJ01034061\佐谷霞巳はあなたがいないと生きられない\www\save\file1.rpgsave"
            )),
            "Satani_Kasumi_cant_Live_Without_You-v1.12/RJ01034061/佐谷霞巳はあなたがいないと生きられない/www/save/file1.rpgsave"
        );
        assert!(
            c.join(r"Case Files ~The Wife~\Case Files ~The Wife~\Save01.rvdata2")
                .exists()
        );
        for d in fs::read_dir(&c).unwrap().flatten() {
            assert!(d.path().join("game.json").exists(), "{:?}", d.path());
        }
        for s in [
            "pdf-pages-to-jpg",
            "Guide love and ledger.pdf",
            r"Batch nov\notes.txt",
            "_CommonRedist",
        ] {
            assert!(e.src.join(s).exists(), "{s}");
        }
        assert_eq!(status(&e, R1), RunStatus::Complete);
        let l = last.unwrap();
        assert_eq!(l.done, l.total);
    }

    #[test]
    fn undo_restores_everything() {
        let e = messy();
        let before = snapshot(&e.src);
        run(&e, R1);
        assert_ne!(snapshot(&e.src), before);
        let rep = undo(&jpath(&e, R1), 6, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert_eq!(snapshot(&e.src), before);
        for d in ["common", "inbox", "archive"] {
            assert!(!e.t.join(d).exists(), "{d}");
        }
        assert_eq!(status(&e, R1), RunStatus::Undone);
    }

    fn crash_then_resume(at: CrashPoint) -> Env {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        let seq = third_move(&p);
        execute_crashing(&p, R1, seq, at).unwrap();
        assert_eq!(status(&e, R1), RunStatus::Incomplete);
        let rep = resume(&jpath(&e, R1), 7, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert_eq!(status(&e, R1), RunStatus::Complete);
        let run = load_run(&jpath(&e, R1)).unwrap();
        assert!(matches!(
            run.entries[seq].state,
            EntryState::Done { noop: false }
        ));
        assert!(
            !run.entries
                .iter()
                .any(|x| matches!(x.state, EntryState::Failed(_)))
        );
        // Final state equal to an uninterrupted run.
        let r = messy();
        run_ref(&r);
        assert_eq!(shape(&e.t.join("common")), shape(&r.t.join("common")));
        assert_eq!(shape(&e.t.join("archive")), shape(&r.t.join("archive")));
        assert_eq!(shape(&e.t.join("inbox")), shape(&r.t.join("inbox")));
        assert_eq!(shape(&e.src), shape(&r.src));
        e
    }

    fn run_ref(r: &Env) {
        assert!(run(r, R1).failed.is_empty());
    }

    #[test]
    fn resume_after_crash_after_intent() {
        crash_then_resume(CrashPoint::AfterIntent);
    }

    #[test]
    fn resume_after_crash_after_action() {
        crash_then_resume(CrashPoint::AfterAction);
    }

    #[test]
    fn resume_finished_run_refused() {
        let e = messy();
        run(&e, R1);
        let err = resume(&jpath(&e, R1), 8, &mut |_| {}).unwrap_err();
        assert!(matches!(err, ExecError::AlreadyFinished), "{err}");
    }

    #[test]
    fn move_onto_existing_fails_but_continues() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        let x = e.t.join(r"common\Beta\0.2\x.txt");
        fs::create_dir_all(x.parent().unwrap()).unwrap();
        fs::write(&x, "x").unwrap();
        let rep = execute(&p, R1, 5, &mut |_| {}).unwrap();
        // The failed move, plus the skipped manifest that contained only that version.
        assert_eq!(rep.failed.len(), 2, "{:?}", rep.failed);
        assert!(rep.failed[0].description.contains("Beta-0.2"));
        assert!(rep.failed[1].error.contains("overgeslagen"));
        assert!(!e.t.join(r"common\Beta\game.json").exists());
        assert!(e.src.join(r"Batch nov\Beta-0.2\Beta.exe").exists());
        assert_eq!(fs::read_to_string(&x).unwrap(), "x");
        for a in &p.actions {
            if let Action::Move { from, to } = a {
                if from.ends_with("Beta-0.2") {
                    continue;
                }
                assert!(to.exists() && !from.exists(), "{}", to.display());
            }
        }
    }

    #[test]
    fn undo_is_resumable() {
        let e = messy();
        let before = snapshot(&e.src);
        let p = plan_for(&e.src, &e.t);
        execute(&p, R1, 5, &mut |_| {}).unwrap();
        let seq = third_move(&p);
        undo_crashing(&jpath(&e, R1), seq, CrashPoint::AfterAction).unwrap();
        assert_eq!(status(&e, R1), RunStatus::UndoIncomplete);
        undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert_eq!(snapshot(&e.src), before);
        assert_eq!(status(&e, R1), RunStatus::Undone);

        // And after a crash directly after UndoIntent.
        let e = messy();
        let before = snapshot(&e.src);
        let p = plan_for(&e.src, &e.t);
        execute(&p, R1, 5, &mut |_| {}).unwrap();
        undo_crashing(&jpath(&e, R1), third_move(&p), CrashPoint::AfterIntent).unwrap();
        undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert_eq!(snapshot(&e.src), before);
    }

    #[test]
    fn undo_keeps_nonempty_dir() {
        let e = messy();
        let before = snapshot(&e.src);
        run(&e, R1);
        let note = e.t.join(r"common\Beta\notitie.txt");
        fs::write(&note, "n").unwrap();
        let rep = undo(&jpath(&e, R1), 6, &mut |_| {}).unwrap();
        assert!(note.exists());
        assert!(rep.warnings.iter().any(|w| w.contains("niet leeg")));
        assert_eq!(snapshot(&e.src), before);
    }

    #[test]
    fn undo_restores_previous_manifest() {
        let e = messy();
        let m = GameManifest {
            schema: MANIFEST_SCHEMA,
            id: "oud-id".into(),
            title: "Summertime".into(),
            versions: vec![],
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
        let x = to_json(&m);
        let gj = e.t.join(r"common\Summertime\game.json");
        fs::create_dir_all(gj.parent().unwrap()).unwrap();
        fs::write(&gj, &x).unwrap();
        let rep = run(&e, R1);
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert_ne!(fs::read_to_string(&gj).unwrap(), x);
        undo(&jpath(&e, R1), 6, &mut |_| {}).unwrap();
        assert_eq!(fs::read_to_string(&gj).unwrap(), x);
    }

    #[test]
    fn resume_redo_manifest_keeps_original_previous() {
        // Crash after write_atomic but before Done: previous in the Intent must keep the old contents.
        let e = messy();
        let m_path = e.t.join(r"common\Summertime\game.json");
        let m = GameManifest {
            schema: MANIFEST_SCHEMA,
            id: "oud-id".into(),
            title: "Summertime".into(),
            versions: vec![],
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
        let x = to_json(&m);
        fs::create_dir_all(m_path.parent().unwrap()).unwrap();
        fs::write(&m_path, &x).unwrap();
        let p = plan_for(&e.src, &e.t);
        let seq = p
            .actions
            .iter()
            .position(|a| matches!(a, Action::WriteManifest { path, .. } if *path == m_path))
            .unwrap();
        execute_crashing(&p, R1, seq, CrashPoint::AfterAction).unwrap();
        assert_ne!(fs::read_to_string(&m_path).unwrap(), x);
        resume(&jpath(&e, R1), 7, &mut |_| {}).unwrap();
        let recs = read_records(&jpath(&e, R1)).unwrap();
        let intents = recs
            .iter()
            .filter(|r| matches!(r, Record::Intent { seq: s, .. } if *s == seq))
            .count();
        assert_eq!(intents, 1);
        undo(&jpath(&e, R1), 8, &mut |_| {}).unwrap();
        assert_eq!(fs::read_to_string(&m_path).unwrap(), x);
        let st = replay(&recs).unwrap();
        assert_eq!(st.entries[seq].previous.as_deref(), Some(x.as_str()));
    }

    #[test]
    fn undo_only_latest() {
        let e = messy();
        let src2 = e._d.path().join("src2");
        fs::create_dir_all(src2.join("Gamma v1")).unwrap();
        fs::write(src2.join(r"Gamma v1\Gamma.exe"), "g").unwrap();
        run(&e, R1);
        let p2 = plan_for(&src2, &e.t);
        execute(&p2, R2, 6, &mut |_| {}).unwrap();
        let err = undo(&jpath(&e, R1), 7, &mut |_| {}).unwrap_err();
        assert!(matches!(err, ExecError::NotLatest), "{err}");
        undo(&jpath(&e, R2), 8, &mut |_| {}).unwrap();
        undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
    }

    #[test]
    fn blocked_plan_refused() {
        let e = messy();
        let mut p = plan_for(&e.src, &e.t);
        p.problems.push(PlanProblem::TargetInsideSource);
        let err = execute(&p, R1, 5, &mut |_| {}).unwrap_err();
        assert!(matches!(err, ExecError::Blocked(_)));
        assert!(!jpath(&e, R1).exists());
        assert!(!journal_dir(&e.t).exists());
    }

    #[test]
    fn dry_run_reports_conflicts() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        assert_eq!(dry_run(&p), vec![]);
        let before = (snapshot(&e.src), e.t.exists());
        fs::create_dir_all(e.t.join(r"common\Summertime\2")).unwrap();
        let t_before = snapshot(&e.t);
        let r = dry_run(&p);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].error.contains("bestaat al"));
        assert_eq!(snapshot(&e.t), t_before);
        assert_eq!(before.0, snapshot(&e.src));
    }

    #[test]
    fn damaged_journal_refused() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        execute_crashing(&p, R1, third_move(&p), CrashPoint::AfterAction).unwrap();
        let path = jpath(&e, R1);
        // Damaged line.
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        io::Write::write_all(&mut f, b"geen json\n").unwrap();
        drop(f);
        let src_before = snapshot(&e.src);
        assert!(matches!(
            resume(&path, 1, &mut |_| {}),
            Err(ExecError::Journal(_))
        ));
        assert!(matches!(
            undo(&path, 1, &mut |_| {}),
            Err(ExecError::Journal(_))
        ));
        assert_eq!(snapshot(&e.src), src_before);

        // Orphan record.
        let e2 = messy();
        let p2 = plan_for(&e2.src, &e2.t);
        execute(&p2, R1, 5, &mut |_| {}).unwrap();
        let path2 = jpath(&e2, R1);
        let mut f = fs::OpenOptions::new().append(true).open(&path2).unwrap();
        io::Write::write_all(&mut f, b"{\"rec\":\"done\",\"seq\":999}\n").unwrap();
        drop(f);
        let t_before = snapshot(&e2.t);
        assert!(matches!(
            undo(&path2, 1, &mut |_| {}),
            Err(ExecError::Journal(_))
        ));
        assert_eq!(snapshot(&e2.t), t_before);

        // Unreadable journal (no Begin) must never silently "succeed".
        let e3 = messy();
        let jd = journal_dir(&e3.t);
        fs::create_dir_all(&jd).unwrap();
        let path3 = jd.join(format!("{R1}.jsonl"));
        fs::write(&path3, "rommel\n").unwrap();
        assert!(undo(&path3, 1, &mut |_| {}).is_err());
        assert!(resume(&path3, 1, &mut |_| {}).is_err());
        assert!(matches!(
            undo(&jd.join("bestaat-niet.jsonl"), 1, &mut |_| {}),
            Err(ExecError::NoSuchRun(_))
        ));
    }

    fn gamma_src(e: &Env) -> PathBuf {
        let src2 = e._d.path().join("src2");
        fs::create_dir_all(src2.join("Gamma v1")).unwrap();
        fs::write(src2.join(r"Gamma v1\Gamma.exe"), "g").unwrap();
        src2
    }

    #[test]
    fn conflicting_intents_refused() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        execute_crashing(&p, R1, third_move(&p), CrashPoint::AfterAction).unwrap();
        let path = jpath(&e, R1);
        let rec = Record::Intent {
            seq: 0,
            action: Action::MkDir {
                path: e.t.join("elders"),
            },
            previous: None,
        };
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        io::Write::write_all(
            &mut f,
            format!("{}\n", serde_json::to_string(&rec).unwrap()).as_bytes(),
        )
        .unwrap();
        drop(f);
        assert!(!load_run(&path).unwrap().conflicting_intents.is_empty());
        let before = (snapshot(&e.src), snapshot(&e.t));
        assert!(matches!(
            resume(&path, 1, &mut |_| {}),
            Err(ExecError::Journal(_))
        ));
        assert!(matches!(
            undo(&path, 1, &mut |_| {}),
            Err(ExecError::Journal(_))
        ));
        assert_eq!(before, (snapshot(&e.src), snapshot(&e.t)));
    }

    #[test]
    fn undo_incomplete_run_with_pending_entries() {
        for at in [CrashPoint::AfterAction, CrashPoint::AfterIntent] {
            let e = messy();
            let before = snapshot(&e.src);
            let p = plan_for(&e.src, &e.t);
            execute_crashing(&p, R1, third_move(&p), at).unwrap();
            assert_eq!(status(&e, R1), RunStatus::Incomplete);
            let rep = undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
            assert!(rep.failed.is_empty(), "{:?}", rep.failed);
            assert_eq!(snapshot(&e.src), before, "{at:?}");
            assert_eq!(status(&e, R1), RunStatus::Undone);
            assert!(!e.t.join("common").exists());
        }
    }

    #[test]
    fn failed_undo_step_does_not_block_older_run() {
        let e = messy();
        let src2 = gamma_src(&e);
        run(&e, R1);
        let p2 = plan_for(&src2, &e.t);
        execute(&p2, R2, 6, &mut |_| {}).unwrap();
        // Source and target both exist again: restoring is permanently impossible.
        fs::create_dir_all(src2.join("Gamma v1")).unwrap();
        let rep = undo(&jpath(&e, R2), 7, &mut |_| {}).unwrap();
        assert_eq!(rep.failed.len(), 1, "{:?}", rep.failed);
        assert_eq!(status(&e, R2), RunStatus::UndoneWithErrors);
        // Retrying is allowed, and the older run is not blocked.
        assert_eq!(
            undo(&jpath(&e, R2), 8, &mut |_| {}).unwrap().failed.len(),
            1
        );
        let before = snapshot(&e.src);
        undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert_ne!(snapshot(&e.src), before);
        assert_eq!(status(&e, R1), RunStatus::Undone);
    }

    #[test]
    fn unreadable_placeholder_does_not_block_undo() {
        let e = messy();
        run(&e, R1);
        fs::write(jpath(&e, R2), "rommel\n").unwrap();
        undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert_eq!(status(&e, R1), RunStatus::Undone);
    }

    #[test]
    fn undo_keeps_manifest_changed_by_user() {
        let e = messy();
        run(&e, R1);
        let gj = e.t.join(r"common\Beta\game.json");
        fs::write(&gj, r#"{"id":"van-gebruiker"}"#).unwrap();
        let rep = undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert!(
            rep.failed
                .iter()
                .any(|f| f.description.contains("game.json"))
        );
        assert!(gj.exists());
        assert_eq!(status(&e, R1), RunStatus::UndoneWithErrors);
    }

    #[test]
    fn resume_pending_existing_mkdir_is_noop() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        assert!(matches!(p.actions[0], Action::MkDir { .. }));
        execute_crashing(&p, R1, 0, CrashPoint::AfterAction).unwrap();
        resume(&jpath(&e, R1), 7, &mut |_| {}).unwrap();
        let st = load_run(&jpath(&e, R1)).unwrap();
        assert_eq!(st.entries[0].state, EntryState::Done { noop: true });
    }

    #[test]
    fn resume_refuses_plan_mismatch() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        execute_crashing(&p, R1, third_move(&p), CrashPoint::AfterIntent).unwrap();
        let mut acts = p.actions.clone();
        acts[0] = Action::MkDir {
            path: e.t.join("anders"),
        };
        let pj = journal_dir(&e.t).join(format!("{R1}.plan.json"));
        fs::write(&pj, serde_json::to_string(&acts).unwrap()).unwrap();
        let before = (snapshot(&e.src), snapshot(&e.t));
        assert!(matches!(
            resume(&jpath(&e, R1), 1, &mut |_| {}),
            Err(ExecError::Journal(_))
        ));
        assert_eq!(before, (snapshot(&e.src), snapshot(&e.t)));
    }

    fn edited(gj: &Path) -> String {
        let t = fs::read_to_string(gj).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&t).unwrap();
        v["playtimeSecs"] = serde_json::json!(4242);
        let out = serde_json::to_string_pretty(&v).unwrap();
        fs::write(gj, &out).unwrap();
        out
    }

    fn baks(e: &Env) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(journal_dir(&e.t))
            .unwrap()
            .flatten()
            .map(|d| d.path())
            .filter(|p| p.to_string_lossy().contains(".game.json.bak"))
            .collect();
        v.sort();
        v
    }

    fn old_manifest() -> GameManifest {
        GameManifest {
            schema: MANIFEST_SCHEMA,
            id: "oud-id".into(),
            title: "Summertime".into(),
            versions: vec![],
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
        }
    }

    #[test]
    fn undo_backs_up_changed_same_id_manifest() {
        let e = messy();
        run(&e, R1);
        let gj = e.t.join(r"common\Beta\game.json");
        let user = edited(&gj);
        let rep = undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(rep.warnings.iter().any(|w| w.contains(".game.json.bak")));
        let b = baks(&e);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).unwrap(), user);
        assert!(!gj.exists());
        assert_eq!(status(&e, R1), RunStatus::Undone);
    }

    #[test]
    fn undo_restore_backs_up_changed_manifest_first() {
        let e = messy();
        let x = to_json(&old_manifest());
        let gj = e.t.join(r"common\Summertime\game.json");
        fs::create_dir_all(gj.parent().unwrap()).unwrap();
        fs::write(&gj, &x).unwrap();
        run(&e, R1);
        let user = edited(&gj);
        let rep = undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(rep.warnings.iter().any(|w| w.contains(".game.json.bak")));
        let b = baks(&e);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).unwrap(), user);
        assert_eq!(fs::read_to_string(&gj).unwrap(), x);
    }

    #[test]
    fn redo_backs_up_changed_same_id_manifest() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        let gj = e.t.join(r"common\Beta\game.json");
        let seq = p
            .actions
            .iter()
            .position(|a| matches!(a, Action::WriteManifest { path, .. } if *path == gj))
            .unwrap();
        execute_crashing(&p, R1, seq, CrashPoint::AfterIntent).unwrap();
        // Between crash and resume a changed game.json with the same id appears.
        let Action::WriteManifest { json, .. } = &p.actions[seq] else {
            unreachable!()
        };
        let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
        v["playtimeSecs"] = serde_json::json!(7);
        let user = serde_json::to_string_pretty(&v).unwrap();
        fs::write(&gj, &user).unwrap();
        let rep = resume(&jpath(&e, R1), 7, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(rep.warnings.iter().any(|w| w.contains(".game.json.bak")));
        let b = baks(&e);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).unwrap(), user);
        assert_eq!(fs::read_to_string(&gj).unwrap(), *json);
    }

    #[test]
    fn effective_manifest_edge_cases() {
        use crate::manifest::ManifestVersion;
        use crate::model::Engine;
        let ver = |folder: &str, lp: Option<i64>| ManifestVersion {
            folder: folder.into(),
            version: Some(folder.into()),
            label: None,
            engine: Engine::RenPy,
            launch: None,
            user_override: false,
            added_at: 1,
            size_bytes: None,
            last_played: lp,
            original_name: None,
            source_archive: None,
            file_count: None,
            playtime_secs: 0,
            extra: Default::default(),
        };
        let dir = PathBuf::from(r"C:\x\common\G");
        let path = dir.join("game.json");
        let bad = vec![dir.join("0.2")];
        // No versions left: failed, even with an existing manifest.
        let mut m = old_manifest();
        m.versions = vec![ver("0.2", None)];
        let prev = Some(to_json(&old_manifest()));
        assert!(effective_manifest(&path, &to_json(&m), &prev, &bad).is_err());
        // Unreadable json: error, not the original text.
        assert!(effective_manifest(&path, "kapot", &None, &bad).is_err());
        // last_played does not drop below the existing level.
        let mut m = old_manifest();
        m.versions = vec![ver("0.2", Some(100)), ver("0.1", Some(10))];
        m.last_played = Some(100);
        let mut p = old_manifest();
        p.last_played = Some(80);
        let out = effective_manifest(&path, &to_json(&m), &Some(to_json(&p)), &bad).unwrap();
        let out: GameManifest = serde_json::from_str(&out).unwrap();
        assert_eq!(out.last_played, Some(80));
        assert_eq!(out.versions.len(), 1);
    }

    #[test]
    fn undo_pending_close_waits_for_first_undo_intent() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        execute_crashing(&p, R1, third_move(&p), CrashPoint::AfterIntent).unwrap();
        let run = load_run(&jpath(&e, R1)).unwrap();
        let last_done = run
            .entries
            .iter()
            .rev()
            .find(|x| matches!(x.state, EntryState::Done { noop: false }))
            .unwrap()
            .seq;
        undo_crashing(&jpath(&e, R1), last_done, CrashPoint::AfterIntent).unwrap();
        let run = load_run(&jpath(&e, R1)).unwrap();
        assert!(run.undo_started);
        assert!(
            run.entries.iter().any(|x| x.state == EntryState::Pending),
            "pending-entry mag nog niet afgesloten zijn"
        );
        assert!(matches!(
            resume(&jpath(&e, R1), 1, &mut |_| {}),
            Err(ExecError::AlreadyFinished)
        ));
        // Continuing the undo then succeeds completely.
        undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert_eq!(status(&e, R1), RunStatus::Undone);
    }

    #[test]
    fn redo_backs_up_changed_existing_manifest() {
        let e = messy();
        let gj = e.t.join(r"common\Summertime\game.json");
        fs::create_dir_all(gj.parent().unwrap()).unwrap();
        fs::write(&gj, to_json(&old_manifest())).unwrap();
        let p = plan_for(&e.src, &e.t);
        let seq = p
            .actions
            .iter()
            .position(|a| matches!(a, Action::WriteManifest { path, .. } if *path == gj))
            .unwrap();
        execute_crashing(&p, R1, seq, CrashPoint::AfterIntent).unwrap();
        // The launcher updates game.json between crash and resume.
        let user = edited(&gj);
        let rep = resume(&jpath(&e, R1), 7, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(rep.warnings.iter().any(|w| w.contains(".game.json.bak")));
        let b = baks(&e);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(fs::read_to_string(&b[0]).unwrap(), user);
        let Action::WriteManifest { json, .. } = &p.actions[seq] else {
            unreachable!()
        };
        assert_eq!(fs::read_to_string(&gj).unwrap(), *json);
    }

    #[test]
    fn undo_of_filtered_manifest_makes_no_backup() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        let blocker = e.t.join(r"common\Summertime\2\x.txt");
        fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        fs::write(&blocker, "x").unwrap();
        let rep = execute(&p, R1, 5, &mut |_| {}).unwrap();
        // The failed version plus the skipped archive.
        assert_eq!(rep.failed.len(), 2, "{:?}", rep.failed);
        let gj = e.t.join(r"common\Summertime\game.json");
        assert!(gj.exists());
        let rep = undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(!rep.warnings.iter().any(|w| w.contains("gewijzigd")));
        assert!(baks(&e).is_empty());
        assert!(!gj.exists());
        assert!(blocker.exists());
    }

    #[test]
    fn existing_backups_are_reported_after_crash() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        execute(&p, R1, 5, &mut |_| {}).unwrap();
        let gj = e.t.join(r"common\Beta\game.json");
        let seq = p
            .actions
            .iter()
            .position(|a| matches!(a, Action::WriteManifest { path, .. } if *path == gj))
            .unwrap();
        edited(&gj);
        undo_crashing(&jpath(&e, R1), seq, CrashPoint::AfterAction).unwrap();
        assert_eq!(baks(&e).len(), 1);
        let rep = undo(&jpath(&e, R1), 9, &mut |_| {}).unwrap();
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.starts_with("Back-up van gewijzigde game.json:")
                    && w.contains(".game.json.bak")),
            "{:?}",
            rep.warnings
        );
    }

    #[test]
    fn duplicate_run_id_never_overwrites_plan_json() {
        let e = messy();
        run(&e, R1);
        let pj = journal_dir(&e.t).join(format!("{R1}.plan.json"));
        let before = fs::read_to_string(&pj).unwrap();
        let src2 = gamma_src(&e);
        let p2 = plan_for(&src2, &e.t);
        assert!(execute(&p2, R1, 6, &mut |_| {}).is_err());
        assert_eq!(fs::read_to_string(&pj).unwrap(), before);
    }

    #[test]
    fn resume_respects_archive_links() {
        let e = messy();
        let p = plan_for(&e.src, &e.t);
        let blocker = e.t.join(r"common\Summertime\2\x.txt");
        fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        fs::write(&blocker, "x").unwrap();
        // An archive whose versions all fail (see undo_of_filtered_manifest_makes_no_backup).
        let (arch, needs) = p
            .archive_links
            .iter()
            .find(|(_, n)| {
                !n.is_empty()
                    && n.iter().all(|s| {
                        matches!(&p.actions[*s], Action::Move { to, .. }
                            if to.starts_with(e.t.join(r"common\Summertime\2")))
                    })
            })
            .cloned()
            .expect("archief gekoppeld aan de geblokkeerde versie");
        let Action::Move {
            from: afrom,
            to: ato,
        } = p.actions[arch].clone()
        else {
            unreachable!()
        };
        // Crash after the Intent of the failing version: the archive has no journal line yet.
        execute_crashing(&p, R1, needs[0], CrashPoint::AfterIntent).unwrap();
        let rep = resume(&jpath(&e, R1), 7, &mut |_| {}).unwrap();
        assert!(
            rep.failed.iter().any(|f| f.error.contains("overgeslagen")),
            "{:?}",
            rep.failed
        );
        assert!(afrom.exists(), "archief mag niet verplaatst zijn");
        assert!(!ato.exists());
    }
}
