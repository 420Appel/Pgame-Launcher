//! Renaming game folders to their title (`common\<old>` -> `common\<new>`), per game or in bulk
//! ("Mappen met een RJ-naam hernoemen"). Only on request, never automatically.
//!
//! Rules (see also AGENTS.md, rule 3):
//! - Only `common\<folder>` -> `common\<folder>` via `safe_rename` (never overwrite), as a run in the
//!   organizer journal (mode `rename`), so resume, undo and the list of earlier
//!   runs ("Mappen hernoemen") work along. Never delete.
//! - Target name = the cleaned-up title: `<>:"/\|?*` and control characters replaced, dots and spaces
//!   at the edges removed, reserved names (CON, PRN, ...) get a `_` appended, at most 120 characters,
//!   unique within `common` (case-insensitive) with " (2)" and so on.
//! - An equal name or a difference in case only is skipped (Windows sees that as
//!   the same folder; a two-step rename is not worth the risk).
//! - Stored references to the old folder name: `game.json` (only an absolute `saveDirOverride`
//!   inside the old folder, updated in the same run); the index (game and version ids stay the same,
//!   see `Library::apply_folder_renames`); save proposals and the scraper cache (candidates,
//!   `enriched.json`) follow the new name. Session files are never needed: a game with a
//!   (waiting or waiting-to-be-recorded) session is refused.

use crate::attachments::is_reparse;
use crate::fsops::{extended, is_within, write_atomic};
use crate::i18n::tr;
use crate::journal::Action;
use crate::manifest::{GameManifest, MANIFEST_FILE, read_manifest, to_json};
use crate::organizer::exec::{self, ExecError, ExecReport, FailedAction, Progress};
use crate::organizer::plan::ReorgPlan;
use crate::scrape::normalize::{code_in, is_placeholder_title};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Reserved Windows device names: CON, PRN, AUX, NUL, COM0-9 and LPT0-9 (also with the
/// superscript digits Â¹ Â² Â³), with or without extension.
fn is_reserved_stem(stem: &str) -> bool {
    let l = stem.to_lowercase();
    if matches!(l.as_str(), "con" | "prn" | "aux" | "nul") {
        return true;
    }
    let mut chars = l.chars();
    let head: String = chars.by_ref().take(3).collect();
    matches!(head.as_str(), "com" | "lpt")
        && matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³'))
        && chars.next().is_none()
}

fn has_code(name: &str) -> bool {
    code_in(name).is_some()
}
/// Maximum length (in characters) of a game folder name.
pub const MAX_NAME: usize = 120;

/// Turns a title into a valid Windows folder name (empty if nothing remains).
pub fn sanitize_folder_name(title: &str) -> String {
    let mut s = String::with_capacity(title.len());
    for c in title.chars() {
        match c {
            ':' | '|' => s.push_str(" - "),
            '/' | '\\' => s.push('-'),
            '<' | '>' | '"' | '?' | '*' => s.push(' '),
            c if c.is_control() => s.push(' '),
            c => s.push(c),
        }
    }
    let mut s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > MAX_NAME {
        s = s.chars().take(MAX_NAME).collect();
    }
    // A leading dot would hide the folder from the scan (`common\.x` is skipped).
    let mut s = s
        .trim_start_matches('.')
        .trim_end_matches(['.', ' '])
        .trim_start()
        .to_string();
    // Windows also reads `lpt1.txt` as a device: the `_` goes after the name, before the first dot.
    let (stem, rest) = match s.find('.') {
        Some(i) => (s[..i].trim_end().to_string(), s[i..].to_string()),
        None => (s.clone(), String::new()),
    };
    if is_reserved_stem(&stem) {
        s = format!("{stem}_{rest}");
    }
    s
}

/// First free name: `base`, otherwise `base (2)`, `base (3)`, ... (case-insensitive, at most
/// `MAX_NAME` characters). `taken` contains lowercase letters.
pub fn unique_target(base: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(&base.to_lowercase()) {
        return base.to_string();
    }
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let keep = MAX_NAME.saturating_sub(suffix.chars().count());
            let head: String = base.chars().take(keep).collect();
            format!("{}{suffix}", head.trim_end_matches(['.', ' ']))
        })
        .find(|c| !taken.contains(&c.to_lowercase()))
        .expect("oneindige reeks")
}

/// Selection for a rename proposal.
#[derive(Debug, Clone, PartialEq)]
pub enum Select {
    /// These games (ids).
    Ids(Vec<i64>),
    /// All games whose folder name is a placeholder with an RJ code and whose title is real.
    AllRj,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameItem {
    pub game_id: i64,
    pub title: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameSkip {
    pub game_id: i64,
    pub title: String,
    pub from: String,
    /// Already translated reason.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RenamePlan {
    pub items: Vec<RenameItem>,
    pub skipped: Vec<RenameSkip>,
    /// Reasons why nothing can be executed (already translated).
    pub problems: Vec<String>,
}

impl RenamePlan {
    pub fn blocked(&self) -> bool {
        !self.problems.is_empty()
    }
}

fn names_in(common: &Path) -> HashSet<String> {
    fs::read_dir(extended(common))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

/// Builds the proposal. `games` = `(id, folder name)` from the index; `blocked` gives per game a
/// reason (already translated) why it may not be renamed right now (playing, session, scraper).
/// Only reads.
pub fn plan_rename(
    lib: &Path,
    games: &[(i64, String)],
    select: &Select,
    blocked: &dyn Fn(i64, &str) -> Option<String>,
) -> RenamePlan {
    let common = lib.join("common");
    let mut plan = RenamePlan::default();
    let mut taken = names_in(&common);
    let mut cands: Vec<(i64, String)> = Vec::new();
    match select {
        Select::Ids(ids) => {
            let mut seen: HashSet<i64> = HashSet::new();
            for id in ids.iter().filter(|id| seen.insert(**id)) {
                match games.iter().find(|(g, _)| g == id) {
                    Some((g, f)) => cands.push((*g, f.clone())),
                    None => plan.skipped.push(RenameSkip {
                        game_id: *id,
                        title: String::new(),
                        from: String::new(),
                        reason: tr("rename.skip_unknown", &[]),
                    }),
                }
            }
        }
        Select::AllRj => {
            cands = games
                .iter()
                .filter(|(_, f)| is_placeholder_title(f) && has_code(f))
                .cloned()
                .collect();
            cands.sort_by_key(|(_, f)| f.to_lowercase());
        }
    }
    for (id, folder) in cands {
        let dir = common.join(&folder);
        let skip = |plan: &mut RenamePlan, title: &str, key: &str| {
            plan.skipped.push(RenameSkip {
                game_id: id,
                title: title.to_string(),
                from: folder.clone(),
                reason: tr(key, &[]),
            })
        };
        let real_dir = fs::symlink_metadata(extended(&dir))
            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m));
        if !real_dir {
            skip(&mut plan, "", "rename.skip_missing");
            continue;
        }
        let title = match read_manifest(&dir) {
            Ok(Some(m)) => m.title.trim().to_string(),
            _ => {
                skip(&mut plan, "", "rename.skip_manifest");
                continue;
            }
        };
        if matches!(select, Select::AllRj) && (title.is_empty() || is_placeholder_title(&title)) {
            // No real title known: nothing to rename to (and not even worth mentioning).
            continue;
        }
        let base = sanitize_folder_name(&title);
        if base.is_empty() {
            skip(&mut plan, &title, "rename.skip_empty");
            continue;
        }
        let own = folder.to_lowercase();
        if base.to_lowercase() == own {
            skip(&mut plan, &title, "rename.skip_same");
            continue;
        }
        if let Some(reason) = blocked(id, &folder) {
            plan.skipped.push(RenameSkip {
                game_id: id,
                title,
                from: folder,
                reason,
            });
            continue;
        }
        // The game's own (old) name does not count as taken for its own target.
        taken.remove(&own);
        let to = unique_target(&base, &taken);
        taken.insert(own.clone());
        if to.to_lowercase() == own {
            skip(&mut plan, &title, "rename.skip_same");
            continue;
        }
        taken.insert(to.to_lowercase());
        plan.items.push(RenameItem {
            game_id: id,
            title,
            from: folder,
            to,
        });
    }
    plan
}

/// The `game.json` of the new folder, if there is anything to change: `saveDirOverride` is an
/// absolute path inside the old folder (follows the new folder), and/or the old folder name contains an
/// RJ/VJ/BJ code that is not yet in `externalIds.rj` (otherwise search loses that code).
fn manifest_with_moved_override(old_dir: &Path, new_dir: &Path) -> Option<GameManifest> {
    let mut m = read_manifest(old_dir).ok().flatten()?;
    let mut changed = false;
    if let Some(o) = m.save_dir_override.clone()
        && o.is_absolute()
        && is_within(&o, old_dir)
    {
        let n = old_dir.components().count();
        let rest: PathBuf = o.components().skip(n).collect();
        m.save_dir_override = Some(new_dir.join(rest));
        changed = true;
    }
    if !m.external_ids.contains_key("rj")
        && let Some(code) = old_dir
            .file_name()
            .and_then(|n| crate::scrape::normalize::code_in(&n.to_string_lossy()))
    {
        m.external_ids.insert("rj".to_string(), code);
        changed = true;
    }
    changed.then_some(m)
}

/// Turns the proposal into journal actions (source == target == library).
pub fn rename_reorg_plan(lib: &Path, items: &[RenameItem]) -> Result<ReorgPlan, String> {
    if items.is_empty() {
        return Err(tr("rename.nothing", &[]));
    }
    let common = lib.join("common");
    let mut actions: Vec<Action> = Vec::new();
    for it in items {
        let (from, to) = (common.join(&it.from), common.join(&it.to));
        actions.push(Action::Move {
            from: from.clone(),
            to: to.clone(),
        });
        if let Some(m) = manifest_with_moved_override(&from, &to) {
            actions.push(Action::WriteManifest {
                path: to.join(MANIFEST_FILE),
                json: to_json(&m),
            });
        }
    }
    Ok(ReorgPlan {
        id: format!("rename-{}", uuid::Uuid::new_v4()),
        source: lib.to_path_buf(),
        target: lib.to_path_buf(),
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
pub fn rename_check(lib: &Path, items: &[RenameItem]) -> Vec<FailedAction> {
    match rename_reorg_plan(lib, items) {
        Ok(r) => exec::dry_run_rename(&r),
        Err(e) => vec![FailedAction {
            description: tr("rename.title", &[]),
            error: e,
            from: None,
            to: None,
        }],
    }
}

/// Executes the proposal with a journal. The caller checks the dry run beforehand.
pub fn rename_run(
    lib: &Path,
    items: &[RenameItem],
    run_id: &str,
    now: i64,
    ctl: exec::RunCtl<'_>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ExecReport, ExecError> {
    let reorg = rename_reorg_plan(lib, items).map_err(invalid)?;
    exec::execute_rename(&reorg, run_id, now, ctl, progress)
}

fn parse(t: &str) -> io::Result<GameManifest> {
    serde_json::from_str(t)
        .map_err(|e| io::Error::other(tr("exec.manifest_unreadable", &[("error", &e.to_string())])))
}

/// Journal action `WriteManifest` of a rename run: in the CURRENT `game.json` sets only the
/// save path (`saveDirOverride`) from the old to the new value, and only if it still has the
/// old value; everything that changed since planning (play time, metadata) stays.
pub fn write_manifest(path: &Path, json: &str, previous: &Option<String>) -> io::Result<()> {
    let planned = parse(json)?;
    let old = previous
        .as_deref()
        .map(parse)
        .transpose()?
        .ok_or_else(|| io::Error::other(tr("exec.manifest_unexpected", &[])))?;
    let mut cur = parse(&fs::read_to_string(extended(path))?)?;
    if cur.id != planned.id {
        return Err(io::Error::other(tr("exec.manifest_unexpected", &[])));
    }
    let mut changed = false;
    if cur.save_dir_override == old.save_dir_override
        && cur.save_dir_override != planned.save_dir_override
    {
        cur.save_dir_override = planned.save_dir_override;
        changed = true;
    }
    if !cur.external_ids.contains_key("rj")
        && let Some(rj) = planned.external_ids.get("rj")
    {
        cur.external_ids.insert("rj".to_string(), rj.clone());
        changed = true;
    }
    if changed {
        write_atomic(path, &to_json(&cur))?;
    }
    Ok(())
}

/// Undo of `write_manifest`: puts the save path back if it is still our value.
pub fn undo_manifest(path: &Path, json: &str, previous: &Option<String>) -> io::Result<()> {
    let planned = parse(json)?;
    let Some(old) = previous.as_deref().map(parse).transpose()? else {
        return Ok(());
    };
    let text = match fs::read_to_string(extended(path)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut cur = parse(&text)?;
    if cur.id != planned.id {
        return Ok(());
    }
    let mut changed = false;
    if cur.save_dir_override == planned.save_dir_override
        && cur.save_dir_override != old.save_dir_override
    {
        cur.save_dir_override = old.save_dir_override.clone();
        changed = true;
    }
    // Only the code we added (that was not there before us) is removed again.
    if !old.external_ids.contains_key("rj")
        && cur.external_ids.get("rj") == planned.external_ids.get("rj")
        && planned.external_ids.contains_key("rj")
    {
        cur.external_ids.remove("rj");
        changed = true;
    }
    if changed {
        write_atomic(path, &to_json(&cur))?;
    }
    Ok(())
}

/// The `(old, new)` folder names of a rename run, from its `Move` actions (for resume and
/// undo: the index, save proposals and scraper cache then follow the actual state).
pub fn pairs_of_actions(common: &Path, actions: &[Action]) -> Vec<(String, String)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Move { from, to } if from.parent() == Some(common) => Some((
                from.file_name()?.to_string_lossy().into_owned(),
                to.file_name()?.to_string_lossy().into_owned(),
            )),
            _ => None,
        })
        .collect()
}

/// Is this an existing real folder (not a link)?
pub fn dir_exists(p: &Path) -> bool {
    fs::symlink_metadata(extended(p)).is_ok_and(|m| m.is_dir())
}

/// Which direction actually happened for this pair? `Some(true)` = renamed to `new`,
/// `Some(false)` = still (or again) under the old name, `None` = unclear (both or neither).
pub fn direction(common: &Path, old: &str, new: &str) -> Option<bool> {
    match (dir_exists(&common.join(old)), dir_exists(&common.join(new))) {
        (false, true) => Some(true),
        (true, false) => Some(false),
        _ => None,
    }
}

/// Name of the marker file that says the index, save proposals and caches have already followed a
/// (closed) rename run.
fn reconciled_marker(jdir: &Path, run_id: &str) -> PathBuf {
    jdir.join(format!("{run_id}.reconciled"))
}

/// Lets the index, the save proposals, the scraper cache and the queue follow the actual state of the
/// game folders for all rename runs that have not been processed yet: running or interrupted
/// runs (every time again) and closed runs (until they have a `.reconciled` marker). Game and
/// version ids stay the same. Idempotent; to be called when opening the
/// library (before the first scan) and after every execute, resume or undo.
/// `proposals` moves a save proposal under another folder name (with or without slot).
/// Returns messages about what did not work.
pub fn reconcile_runs(
    lib: &mut crate::library::Library,
    proposals: &dyn Fn(&Path, &str, &str) -> io::Result<()>,
) -> Vec<String> {
    use crate::journal::{RunStatus, journal_dir, list_runs};
    let mut warnings = Vec::new();
    if lib.read_only() {
        return warnings;
    }
    let root = lib.root().to_path_buf();
    let jdir = journal_dir(&root);
    let Ok(runs) = list_runs(&jdir) else {
        return warnings;
    };
    let common = root.join("common");
    for run in runs
        .iter()
        .filter(|r| !r.unreadable && r.source == r.target)
    {
        let jp = jdir.join(format!("{}.jsonl", run.run_id));
        if exec::merge_label(&jp, &run.run_id) != "rename" {
            continue;
        }
        let marker = reconciled_marker(&jdir, &run.run_id);
        let status_tag = format!("{:?}", run.status());
        if fs::read_to_string(extended(&marker)).is_ok_and(|t| t.trim() == status_tag) {
            continue;
        }
        let actions: Vec<Action> = run.entries.iter().map(|e| e.action.clone()).collect();
        // `(from, to)` in the direction the folders are actually in now.
        let mut moved: Vec<(String, String)> = Vec::new();
        for (old, new) in pairs_of_actions(&common, &actions) {
            match direction(&common, &old, &new) {
                Some(true) => moved.push((old, new)),
                Some(false) => moved.push((new, old)),
                None => {}
            }
        }
        let mut ok = true;
        if let Err(e) = lib.apply_folder_renames(&moved) {
            warnings.push(e.to_string());
            ok = false;
        }
        for (from, to) in &moved {
            if let Err(e) = proposals(&root, from, to) {
                warnings.push(e.to_string());
                ok = false;
            }
            crate::scrape::folder_cache::rename_folder_cache(&root, from, to);
        }
        let settled = matches!(
            run.status(),
            RunStatus::Complete | RunStatus::Undone | RunStatus::Abandoned
        );
        if ok && settled {
            let _ = write_atomic(&marker, &status_tag);
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{journal_dir, list_runs};
    use tempfile::tempdir;

    const R1: &str = "20261203-120000-aaaa";

    fn game(lib: &Path, folder: &str, title: &str, save_override: Option<PathBuf>) -> PathBuf {
        let g = lib.join("common").join(folder);
        fs::create_dir_all(g.join("1.0")).unwrap();
        fs::write(g.join("1.0").join("Game.exe"), "x").unwrap();
        let mut m: GameManifest = serde_json::from_str(&crate::fixtures::game_json(
            "id-1",
            title,
            "1.0",
            crate::model::Engine::Unknown,
        ))
        .unwrap();
        m.save_dir_override = save_override;
        fs::write(g.join(MANIFEST_FILE), to_json(&m)).unwrap();
        g
    }

    fn none(_: i64, _: &str) -> Option<String> {
        None
    }

    #[test]
    fn sanitize_cases() {
        let cases = [
            ("Love: The Game", "Love - The Game"),
            ("AC/DC", "AC-DC"),
            ("What? <Now> *x*", "What Now x"),
            ("a\tb\nc", "a b c"),
            ("CON", "CON_"),
            ("lpt1.txt", "lpt1_.txt"),
            ("COM0", "COM0_"),
            ("LPT\u{b2}.log", "LPT\u{b2}_.log"),
            ("com9 ", "com9_"),
            ("Console", "Console"),
            ("Aux", "Aux_"),
            ("name. ", "name"),
            ("  spaced   out  ", "spaced out"),
            (".hack//Sign", "hack--Sign"),
            ("???", ""),
            ("", ""),
            ("孕ませ!? 学園", "孕ませ! 学園"),
            ("Case Files ~The Wife~ [RJ1]", "Case Files ~The Wife~ [RJ1]"),
        ];
        for (i, o) in cases {
            assert_eq!(sanitize_folder_name(i), o, "{i:?}");
        }
        let long = sanitize_folder_name(&"ab ".repeat(100));
        assert!(long.chars().count() <= MAX_NAME, "{}", long.chars().count());
        assert!(!long.ends_with(' '));
        assert_eq!(sanitize_folder_name(&"a".repeat(130)).chars().count(), 120);
    }

    #[test]
    fn unique_target_adds_a_counter_within_the_limit() {
        let mut taken: HashSet<String> = HashSet::new();
        assert_eq!(unique_target("Foo", &taken), "Foo");
        taken.insert("foo".into());
        assert_eq!(unique_target("Foo", &taken), "Foo (2)");
        taken.insert("foo (2)".into());
        assert_eq!(unique_target("FOO", &taken), "FOO (3)");
        let long = "x".repeat(120);
        taken.insert(long.clone());
        let u = unique_target(&long, &taken);
        assert_eq!(u.chars().count(), 120);
        assert!(u.ends_with(" (2)"));
    }

    #[test]
    fn placeholder_names() {
        for yes in [
            "[Kimochi] RJ01386981",
            "[Kimochi] RJ01171084 v2.01+DLC",
            "[Kimochi] RJ01549112 64bit",
            "RJ01386981",
            "[Ryuu] [RJ01386981] v1.0 eng",
            "(Otomi-Games) VJ012345 uncensored",
            "",
        ] {
            assert!(is_placeholder_title(yes), "{yes:?}");
        }
        for no in [
            "[Ryuu] [RJ0138] v1.0 eng",
            "Monster Girl Town",
            "[Kimochi] [RJ01353111] 孕ませ学園",
            "[Kimochi] Monster Girl Town RJ01386981",
            "Foo v1.0",
        ] {
            assert!(!is_placeholder_title(no), "{no:?}");
        }
        assert!(has_code("[Kimochi] RJ01386981"));
        assert!(!has_code("[Kimochi] 12345"));
        assert!(!has_code("RJ123"));
    }

    #[test]
    fn plan_renames_to_the_title_and_skips_the_rest() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(lib, "[Kimochi] RJ01386981", "Mama: Tomo?", None);
        game(lib, "Same", "same", None);
        game(lib, "Blank", "???", None);
        game(lib, "Taken Old", "Occupied", None);
        game(lib, "Occupied", "Whatever", None);
        let games = vec![
            (1, "[Kimochi] RJ01386981".to_string()),
            (2, "Same".to_string()),
            (3, "Blank".to_string()),
            (4, "Taken Old".to_string()),
            (9, "Ghost".to_string()),
        ];
        let plan = plan_rename(lib, &games, &Select::Ids(vec![1, 2, 3, 4, 9, 77]), &none);
        let got: Vec<(i64, &str)> = plan
            .items
            .iter()
            .map(|i| (i.game_id, i.to.as_str()))
            .collect();
        assert_eq!(got, vec![(1, "Mama - Tomo"), (4, "Occupied (2)")]);
        let why = |id: i64| {
            plan.skipped
                .iter()
                .find(|s| s.game_id == id)
                .unwrap()
                .reason
                .clone()
        };
        assert_eq!(why(2), tr("rename.skip_same", &[]), "case-only is skipped");
        assert_eq!(why(3), tr("rename.skip_empty", &[]));
        assert_eq!(why(9), tr("rename.skip_missing", &[]));
        assert_eq!(why(77), tr("rename.skip_unknown", &[]));
    }

    #[test]
    fn blocked_games_are_skipped_with_the_reason() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(lib, "Old", "New", None);
        let games = vec![(1, "Old".to_string())];
        let plan = plan_rename(lib, &games, &Select::Ids(vec![1]), &|_, _| {
            Some("playing".into())
        });
        assert!(plan.items.is_empty());
        assert_eq!(plan.skipped[0].reason, "playing");
    }

    #[test]
    fn bulk_selects_only_rj_placeholder_folders_with_a_real_title() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(lib, "[Kimochi] RJ01386981", "Mama Tomo", None); // yes
        game(lib, "[Kimochi] RJ01171084 v2.01+DLC", "RJ01171084", None); // title is a placeholder
        game(lib, "[Kimochi] RJ01549112 64bit", "   ", None); // no title
        game(lib, "Monster Girl Town", "Monster Girl Town!", None); // folder name is already a title
        game(lib, "1.0", "Digits", None); // no RJ code
        game(lib, "[Kimochi] RJ01111111", "Mama Tomo", None); // same title: (2)
        let games: Vec<(i64, String)> = [
            "[Kimochi] RJ01386981",
            "[Kimochi] RJ01171084 v2.01+DLC",
            "[Kimochi] RJ01549112 64bit",
            "Monster Girl Town",
            "1.0",
            "[Kimochi] RJ01111111",
        ]
        .iter()
        .enumerate()
        .map(|(i, f)| (i as i64 + 1, f.to_string()))
        .collect();
        let plan = plan_rename(lib, &games, &Select::AllRj, &none);
        let got: Vec<(&str, &str)> = plan
            .items
            .iter()
            .map(|i| (i.from.as_str(), i.to.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("[Kimochi] RJ01111111", "Mama Tomo"),
                ("[Kimochi] RJ01386981", "Mama Tomo (2)"),
            ]
        );
        assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
    }

    #[test]
    fn rename_moves_the_folder_and_undo_restores_it() {
        let t = tempdir().unwrap();
        let lib = t.path();
        let old = game(lib, "[K] RJ01386981", "Mama Tomo", None);
        fs::create_dir_all(old.join("_attachments")).unwrap();
        fs::write(old.join("_attachments").join("guide.pdf"), "pdf").unwrap();
        fs::create_dir_all(old.join("_media")).unwrap();
        fs::write(old.join("_media").join("cover.png"), "png").unwrap();
        let items = vec![RenameItem {
            game_id: 1,
            title: "Mama Tomo".into(),
            from: "[K] RJ01386981".into(),
            to: "Mama Tomo".into(),
        }];
        assert!(rename_check(lib, &items).is_empty());
        let rep = rename_run(lib, &items, R1, 100, exec::RunCtl::default(), &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let new = lib.join("common").join("Mama Tomo");
        assert!(!old.exists());
        assert!(new.join("1.0").join("Game.exe").is_file());
        assert!(new.join("_attachments").join("guide.pdf").is_file());
        assert!(new.join("_media").join("cover.png").is_file());
        let jp = journal_dir(lib).join(format!("{R1}.jsonl"));
        assert_eq!(exec::merge_label(&jp, R1), "rename");
        let runs = list_runs(&journal_dir(lib)).unwrap();
        assert_eq!(runs[0].status(), crate::journal::RunStatus::Complete);
        let rep = exec::undo(&jp, 200, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        assert!(old.join("1.0").join("Game.exe").is_file());
        assert!(old.join("_attachments").join("guide.pdf").is_file());
        assert!(!new.exists());
    }

    #[test]
    fn rj_code_of_the_old_folder_is_kept_in_external_ids_and_undo_removes_it() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(
            lib,
            "[Kimochi] RJ01386981",
            "Ojisan Escape! File.2 Mune Momi-hen",
            None,
        );
        let items = vec![RenameItem {
            game_id: 1,
            title: "Ojisan Escape! File.2 Mune Momi-hen".into(),
            from: "[Kimochi] RJ01386981".into(),
            to: "Ojisan Escape! File.2 Mune Momi-hen".into(),
        }];
        let rep = rename_run(lib, &items, R1, 100, exec::RunCtl::default(), &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let new = lib
            .join("common")
            .join("Ojisan Escape! File.2 Mune Momi-hen");
        let m = read_manifest(&new).unwrap().unwrap();
        assert_eq!(
            m.external_ids.get("rj").map(String::as_str),
            Some("RJ01386981")
        );
        let jp = journal_dir(lib).join(format!("{R1}.jsonl"));
        let rep = exec::undo(&jp, 200, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let m = read_manifest(&lib.join("common").join("[Kimochi] RJ01386981"))
            .unwrap()
            .unwrap();
        assert!(!m.external_ids.contains_key("rj"));
        // An existing value is left alone.
        let old = lib.join("common").join("[Kimochi] RJ01386981");
        let mut m = m;
        m.external_ids.insert("rj".into(), "RJ00000001".into());
        fs::write(old.join(MANIFEST_FILE), to_json(&m)).unwrap();
        assert!(manifest_with_moved_override(&old, &lib.join("common").join("X")).is_none());
    }

    #[test]
    fn rename_never_overwrites_an_existing_folder() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(lib, "Old", "New", None);
        game(lib, "New", "Other", None);
        let items = vec![RenameItem {
            game_id: 1,
            title: "New".into(),
            from: "Old".into(),
            to: "New".into(),
        }];
        let failed = rename_check(lib, &items);
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert!(lib.join("common/Old/1.0/Game.exe").is_file());
        assert!(lib.join("common/New/1.0/Game.exe").is_file());
    }

    #[test]
    fn save_override_inside_the_old_folder_follows_and_undo_restores_it() {
        let t = tempdir().unwrap();
        let lib = t.path();
        let old_dir = lib.join("common").join("Old");
        let ov = old_dir.join("backup").join("saves");
        game(lib, "Old", "New Title", Some(ov.clone()));
        let items = vec![RenameItem {
            game_id: 1,
            title: "New Title".into(),
            from: "Old".into(),
            to: "New Title".into(),
        }];
        let reorg = rename_reorg_plan(lib, &items).unwrap();
        assert_eq!(reorg.actions.len(), 2);
        // Play time that changes between planning and execution is kept.
        let mut m = read_manifest(&old_dir).unwrap().unwrap();
        m.playtime_secs = 4242;
        fs::write(old_dir.join(MANIFEST_FILE), to_json(&m)).unwrap();
        let rep = rename_run(lib, &items, R1, 100, exec::RunCtl::default(), &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let new_dir = lib.join("common").join("New Title");
        let m = read_manifest(&new_dir).unwrap().unwrap();
        assert_eq!(
            m.save_dir_override,
            Some(new_dir.join("backup").join("saves"))
        );
        assert_eq!(m.playtime_secs, 4242);
        // Played afterwards: undo keeps the play time and puts the path back.
        let mut m = m;
        m.playtime_secs = 5000;
        fs::write(new_dir.join(MANIFEST_FILE), to_json(&m)).unwrap();
        let jp = journal_dir(lib).join(format!("{R1}.jsonl"));
        let rep = exec::undo(&jp, 200, &mut |_| {}).unwrap();
        assert!(rep.failed.is_empty(), "{:?}", rep.failed);
        let m = read_manifest(&old_dir).unwrap().unwrap();
        assert_eq!(m.save_dir_override, Some(ov));
        assert_eq!(m.playtime_secs, 5000);
    }

    #[test]
    fn relative_and_foreign_overrides_are_left_alone() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(lib, "Old", "New", Some(PathBuf::from(r"{versie}\saves")));
        let items = vec![RenameItem {
            game_id: 1,
            title: "New".into(),
            from: "Old".into(),
            to: "New".into(),
        }];
        assert_eq!(rename_reorg_plan(lib, &items).unwrap().actions.len(), 1);
        game(lib, "Old2", "New2", Some(PathBuf::from(r"D:\elders\saves")));
        let items = vec![RenameItem {
            game_id: 2,
            title: "New2".into(),
            from: "Old2".into(),
            to: "New2".into(),
        }];
        assert_eq!(rename_reorg_plan(lib, &items).unwrap().actions.len(), 1);
    }

    #[test]
    fn pairs_and_direction_follow_the_disk() {
        let t = tempdir().unwrap();
        let lib = t.path();
        game(lib, "Old", "New", None);
        let common = lib.join("common");
        let actions = vec![Action::Move {
            from: common.join("Old"),
            to: common.join("New"),
        }];
        let pairs = pairs_of_actions(&common, &actions);
        assert_eq!(pairs, vec![("Old".to_string(), "New".to_string())]);
        assert_eq!(direction(&common, "Old", "New"), Some(false));
        fs::rename(common.join("Old"), common.join("New")).unwrap();
        assert_eq!(direction(&common, "Old", "New"), Some(true));
        fs::create_dir_all(common.join("Old")).unwrap();
        assert_eq!(direction(&common, "Old", "New"), None);
    }
}
