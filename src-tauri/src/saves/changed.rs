//! Fallback: after a play session find the folders changed since the start and keep them as a
//! proposal. Reads only folder names and dates (never file contents), never follows
//! reparse points and never sets an override itself.

use super::is_real_dir;
use super::known::KnownDirs;
use super::resolve::{SaveCandidate, SaveLocation, name_matches};
use crate::fsops::{extended, is_within, write_atomic};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const MAX_PROPOSALS: usize = 5;
/// Margin (seconds) for clock differences and the coarseness of file times.
const SLACK: i64 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRoot {
    pub path: PathBuf,
    pub depth: usize,
    pub location: SaveLocation,
}

/// Roots to search, most likely first (LocalLow, Roaming, Local, My Games,
/// Saved Games, Documents, then the game folder); non-existent roots are dropped.
/// `changed_since` skips a folder that itself appears as a root (My Games not twice).
pub fn fallback_roots(k: &KnownDirs, version_root: &Path) -> Vec<ScanRoot> {
    let raw = [
        (k.local_low.clone(), 3, SaveLocation::UserData),
        (k.appdata.clone(), 3, SaveLocation::UserData),
        (k.local_appdata.clone(), 3, SaveLocation::UserData),
        (k.documents.join("My Games"), 2, SaveLocation::UserData),
        (k.saved_games.clone(), 2, SaveLocation::UserData),
        (k.documents.clone(), 2, SaveLocation::UserData),
        (version_root.to_path_buf(), 3, SaveLocation::InGame),
    ];
    raw.into_iter()
        .filter(|(p, _, _)| is_real_dir(p))
        .map(|(path, depth, location)| ScanRoot {
            path,
            depth,
            location,
        })
        .collect()
}

const EXCLUDED: &[&str] = &[
    "microsoft",
    "packages",
    "temp",
    "google",
    "mozilla",
    "bravesoftware",
    "opera software",
    "discord",
    "nvidia",
    "nvidia corporation",
    "amd",
    "intel",
    "d3dscache",
    "crashdumps",
    "comms",
    "connecteddevicesplatform",
    "programs",
    "npm",
    "npm-cache",
    "pip",
    "code",
    "jetbrains",
    "spotify",
    "steam",
    "unity",
    "electron",
    "history",
    "inetcache",
    "fontcache",
    "iconcache",
    "pgamelauncher",
    "app.pgamelauncher",
    "claude",
    "slack",
    "zoom",
    "teams",
    "adobe",
    "onedrive",
    "epic games",
    "epicgameslauncher",
    "blizzard entertainment",
    "battle.net",
    "ubisoft game launcher",
    "gog.com",
    "ea",
    "origin",
    "riot games",
    "overwolf",
    "cef",
    "virtualstore",
    "chromium",
];

/// Level-1 names that never take part (case-insensitive).
pub fn is_excluded(level1_name: &str) -> bool {
    let n = level1_name.to_lowercase();
    n.starts_with("squirrel") || EXCLUDED.contains(&n.as_str())
}

#[derive(Debug, Clone, Copy)]
pub struct ScanBudget {
    pub max_dirs: usize,
    pub max_millis: u64,
}

impl Default for ScanBudget {
    fn default() -> Self {
        ScanBudget {
            max_dirs: 20_000,
            max_millis: 3_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedDir {
    pub path: PathBuf,
    pub created: bool,
    pub modified: i64,
    pub location: SaveLocation,
    pub score: i32,
    /// Path relative to the scan root (only for `rank`; not stored).
    #[serde(skip)]
    pub rel: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChangedScan {
    pub dirs: Vec<ChangedDir>,
    pub truncated: bool,
    pub visited: usize,
}

fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// Number of folders between two clock checks inside a (possibly huge) folder.
const CLOCK_EVERY: usize = 256;

/// Folders with mtime >= `since - 2` down to the depth of each root; the root itself does not count.
///
/// NTFS semantics: a folder's mtime changes only when an item is directly
/// added, removed or renamed in it; overwriting an existing file does not change the
/// folder's mtime. A folder with only overwritten saves can therefore be missing; the
/// fallback mainly finds new save folders and files.
///
/// Each root gets a fair share of the remaining folder and time budget (unused
/// space carries over). If a root uses up its share, `truncated` is set and the
/// next roots simply continue.
pub fn changed_since(
    roots: &[ScanRoot],
    since: i64,
    budget: &ScanBudget,
    elapsed_ms: &dyn Fn() -> u64,
) -> ChangedScan {
    let mut scan = ChangedScan::default();
    let mut listed: HashSet<String> = HashSet::new();
    let root_keys: HashSet<String> = roots
        .iter()
        .map(|r| r.path.to_string_lossy().to_lowercase())
        .collect();
    let threshold = since - SLACK;
    let n = roots.len();
    for (i, root) in roots.iter().enumerate() {
        let left = n - i;
        let now = elapsed_ms();
        if now > budget.max_millis {
            scan.truncated = true;
            break;
        }
        let deadline = now + (budget.max_millis - now) / left as u64;
        let dir_cap = scan.visited + budget.max_dirs.saturating_sub(scan.visited) / left;
        let mut ticks = 0usize;
        // (path, level of the folder itself)
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.path.clone(), 0)];
        'walk: while let Some((dir, level)) = stack.pop() {
            if level >= root.depth {
                continue;
            }
            if elapsed_ms() > deadline {
                scan.truncated = true;
                break;
            }
            let Ok(rd) = fs::read_dir(extended(&dir)) else {
                continue; // unreadable: silently skip
            };
            for entry in rd.flatten() {
                ticks += 1;
                if ticks.is_multiple_of(CLOCK_EVERY) && elapsed_ms() > deadline {
                    scan.truncated = true;
                    break 'walk;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                // entry.metadata() does not follow links; never enter reparse points.
                if !meta.is_dir()
                    || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    || meta.file_type().is_symlink()
                {
                    continue;
                }
                let name = entry.file_name();
                let path = dir.join(&name);
                if level == 0
                    && root.location == SaveLocation::UserData
                    && is_excluded(&name.to_string_lossy())
                {
                    continue;
                }
                // A folder that is itself another root is scanned there (not twice).
                if root_keys.contains(&path.to_string_lossy().to_lowercase()) {
                    continue;
                }
                if scan.visited >= dir_cap {
                    scan.truncated = true;
                    break 'walk;
                }
                scan.visited += 1;
                let modified = meta.modified().map(unix_secs).unwrap_or(0);
                if modified >= threshold && listed.insert(path.to_string_lossy().to_lowercase()) {
                    let created = meta
                        .created()
                        .map(|c| unix_secs(c) >= threshold)
                        .unwrap_or(false);
                    let rel = path
                        .strip_prefix(&root.path)
                        .map(|r| r.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    scan.dirs.push(ChangedDir {
                        path: path.clone(),
                        created,
                        modified,
                        location: root.location,
                        score: 0,
                        rel,
                    });
                }
                stack.push((path, level + 1));
            }
        }
    }
    scan
}

/// Score: +4 name match on a path segment below the scan root (the root itself and everything
/// above it does not count), +2 new, +1 InGame; ancestors of changed descendants are
/// dropped; sorted by score and modification time descending; at most 5.
pub fn rank(scan: ChangedScan, keys: &[String]) -> Vec<ChangedDir> {
    let mut dirs = scan.dirs;
    // Sorted by path, all descendants of a folder come directly after that folder, so the
    // next element decides whether this is an ancestor (O(n log n)).
    dirs.sort_by(|a, b| a.path.cmp(&b.path));
    let is_ancestor: Vec<bool> = dirs
        .iter()
        .enumerate()
        .map(|(i, d)| {
            dirs.get(i + 1)
                .is_some_and(|next| next.path != d.path && is_within(&next.path, &d.path))
        })
        .collect();
    let mut i = 0;
    dirs.retain(|_| {
        i += 1;
        !is_ancestor[i - 1]
    });
    for d in &mut dirs {
        let mut s = 0;
        if d.rel.split('\\').any(|seg| name_matches(seg, keys)) {
            s += 4;
        }
        if d.created {
            s += 2;
        }
        if d.location == SaveLocation::InGame {
            s += 1;
        }
        d.score = s;
    }
    dirs.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.modified.cmp(&a.modified))
            .then(a.path.cmp(&b.path))
    });
    dirs.truncate(MAX_PROPOSALS);
    dirs
}

/// Fallback only without an override and without any existing candidate.
pub fn needs_fallback(has_override: bool, candidates: &[SaveCandidate]) -> bool {
    !has_override && !candidates.iter().any(|c| c.exists)
}

// ---------- Storing proposals ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProposals {
    pub game_folder: String,
    pub session_started: i64,
    pub found_at: i64,
    pub dirs: Vec<ChangedDir>,
    pub truncated: bool,
}

pub fn proposals_path(lib: &Path) -> PathBuf {
    lib.join(".launcher").join("save_proposals.json")
}

/// Missing -> empty; unreadable or broken -> Err.
pub fn load_proposals(lib: &Path) -> io::Result<Vec<SaveProposals>> {
    let p = proposals_path(lib);
    let text = match fs::read_to_string(extended(&p)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn save_all(lib: &Path, all: &[SaveProposals]) -> io::Result<()> {
    let p = proposals_path(lib);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(extended(parent))?;
    }
    let json = serde_json::to_string_pretty(all)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(&p, &json)
}

/// Replaces the proposal of the same game; empty `dirs` -> store nothing; broken file -> Err.
pub fn store_proposals(lib: &Path, p: SaveProposals) -> io::Result<()> {
    if p.dirs.is_empty() {
        return Ok(());
    }
    let mut all = load_proposals(lib)?;
    all.retain(|x| !x.game_folder.eq_ignore_ascii_case(&p.game_folder));
    all.push(p);
    save_all(lib, &all)
}

/// Takes that game's proposal out (rewrites the file; deletes nothing else).
pub fn dismiss_proposals(lib: &Path, game_folder: &str) -> io::Result<()> {
    let mut all = load_proposals(lib)?;
    let before = all.len();
    all.retain(|x| !x.game_folder.eq_ignore_ascii_case(game_folder));
    if all.len() == before {
        return Ok(());
    }
    save_all(lib, &all)
}

/// Moves the proposal of a renamed game folder to the new name (rewrites the file
/// only if there is a proposal of `from`; an existing proposal of `to` keeps precedence).
pub fn rename_proposals(lib: &Path, from: &str, to: &str) -> io::Result<()> {
    let mut all = load_proposals(lib)?;
    if !all.iter().any(|x| x.game_folder.eq_ignore_ascii_case(from)) {
        return Ok(());
    }
    if all.iter().any(|x| x.game_folder.eq_ignore_ascii_case(to)) {
        all.retain(|x| !x.game_folder.eq_ignore_ascii_case(from));
    } else {
        for x in all
            .iter_mut()
            .filter(|x| x.game_folder.eq_ignore_ascii_case(from))
        {
            x.game_folder = to.to_string();
        }
    }
    save_all(lib, &all)
}

#[cfg(test)]
mod tests {
    use super::super::is_reparse;
    use super::*;
    use std::cell::Cell;
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;
    use tempfile::tempdir;

    fn now() -> i64 {
        unix_secs(SystemTime::now())
    }

    fn zero() -> u64 {
        0
    }

    fn set_mtime(dir: &Path, t: SystemTime) {
        let f = OpenOptions::new()
            .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
            .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
            .open(dir)
            .unwrap();
        f.set_modified(t).unwrap();
    }

    fn mk(root: &Path, rel: &str) -> PathBuf {
        let p = root.join(rel);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn keys(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    fn scan(t: &Path, since: i64) -> ChangedScan {
        let k = KnownDirs::under(t);
        let roots = fallback_roots(&k, &t.join("game"));
        changed_since(&roots, since, &ScanBudget::default(), &zero)
    }

    #[test]
    fn changed_finds_new_save_dir() {
        let t = tempdir().unwrap();
        mk(t.path(), "LocalLow");
        mk(t.path(), "game");
        let since = now();
        let f = mk(t.path(), "LocalLow\\Sand Traveler\\Elven Watcher Demo v0.2");
        fs::write(f.join("save0.dat"), "x").unwrap();
        let s = scan(t.path(), since);
        assert!(s.dirs.iter().any(|d| d.path == f && d.created));
        let r = rank(s, &keys("elvenwatcherdemov02"));
        assert_eq!(r[0].path, f);
        assert!(!r.iter().any(|d| d.path.ends_with("Sand Traveler")));
        assert_eq!(r[0].location, SaveLocation::UserData);
    }

    #[test]
    fn changed_ignores_old_and_excluded() {
        let t = tempdir().unwrap();
        let old = mk(t.path(), "Roaming\\OudeGame\\saves");
        mk(t.path(), "game");
        let since = now();
        let past = SystemTime::now() - Duration::from_secs(3600);
        set_mtime(&old, past);
        set_mtime(old.parent().unwrap(), past);
        let ms = mk(t.path(), "Roaming\\Microsoft\\x");
        let s = scan(t.path(), since);
        assert!(!s.dirs.iter().any(|d| d.path == old));
        assert!(
            !s.dirs
                .iter()
                .any(|d| d.path.starts_with(ms.parent().unwrap()))
        );
        assert!(is_excluded("SQUIRREL-temp") && is_excluded("Microsoft") && !is_excluded("Games"));
    }

    #[test]
    fn changed_skips_reparse_points() {
        let t = tempdir().unwrap();
        let local = mk(t.path(), "Local");
        mk(t.path(), "Local\\Spel\\a");
        let link = local.join("Application Data");
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&local)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("junction maken lukte niet: test overgeslagen");
            return;
        }
        assert!(is_reparse(&link));
        let s = scan(t.path(), now() - 10);
        assert!(s.visited < 50, "visited = {}", s.visited);
        assert!(!s.truncated);
        assert!(!s.dirs.iter().any(|d| d.path.starts_with(&link)));
    }

    #[test]
    fn changed_budget_truncates() {
        let t = tempdir().unwrap();
        for i in 0..30 {
            mk(t.path(), &format!("Roaming\\g{i}"));
        }
        let k = KnownDirs::under(t.path());
        let roots = fallback_roots(&k, &t.path().join("game"));
        let b = ScanBudget {
            max_dirs: 10,
            max_millis: 3_000,
        };
        let s = changed_since(&roots, now() - 10, &b, &zero);
        assert!(s.truncated);
        assert!(s.visited <= 10);
        let calls = Cell::new(0u64);
        let clock = || {
            calls.set(calls.get() + 1);
            4_000
        };
        let s = changed_since(&roots, now() - 10, &ScanBudget::default(), &clock);
        assert!(s.truncated);
        assert_eq!(s.visited, 0);
    }

    #[test]
    fn changed_in_game_dir() {
        let t = tempdir().unwrap();
        let game = mk(t.path(), "game");
        let since = now();
        let sv = mk(&game, "saves");
        fs::write(sv.join("1-1-LT1.save"), "x").unwrap();
        let s = scan(t.path(), since);
        let r = rank(s, &[]);
        assert!(
            r.iter()
                .any(|d| d.path == sv && d.location == SaveLocation::InGame)
        );
        assert!(!r.iter().any(|d| d.path == game));
    }

    #[test]
    fn in_game_dirs_do_not_outrank_matching_user_data() {
        let t = tempdir().unwrap();
        // The game folder carries the title in its path; that must not give a bonus.
        let game = mk(t.path(), "elvenwatcherdemov02");
        mk(t.path(), "LocalLow");
        let since = now();
        let sv = mk(&game, "saves");
        let ll = mk(t.path(), "LocalLow\\Sand Traveler\\Elven Watcher Demo v0.2");
        let k = KnownDirs::under(t.path());
        let roots = fallback_roots(&k, &game);
        let s = changed_since(&roots, since, &ScanBudget::default(), &zero);
        let r = rank(s, &keys("elvenwatcherdemov02"));
        assert_eq!(r[0].path, ll);
        assert!(r.iter().any(|d| d.path == sv));
        assert!(r[0].score > r.iter().find(|d| d.path == sv).unwrap().score);
    }

    #[test]
    fn my_games_not_scanned_twice_and_fair_budget() {
        let t = tempdir().unwrap();
        mk(t.path(), "Documents\\My Games\\Spel\\saves");
        let k = KnownDirs::under(t.path());
        let roots = fallback_roots(&k, &t.path().join("game"));
        let s = changed_since(&roots, now() - 10, &ScanBudget::default(), &zero);
        // Game and saves, each once.
        assert_eq!(s.visited, 2);
        // A first root with many folders must not starve the second.
        let t = tempdir().unwrap();
        for i in 0..40 {
            mk(t.path(), &format!("LocalLow\\g{i}"));
        }
        let want = mk(t.path(), "Saved Games\\Spel");
        let k = KnownDirs::under(t.path());
        let roots = fallback_roots(&k, &t.path().join("game"));
        let b = ScanBudget {
            max_dirs: 20,
            max_millis: 3_000,
        };
        let s = changed_since(&roots, now() - 10, &b, &zero);
        assert!(s.truncated);
        assert!(s.dirs.iter().any(|d| d.path == want));
    }

    fn cand(exists: bool) -> SaveCandidate {
        SaveCandidate {
            path: PathBuf::from("C:\\x"),
            location: SaveLocation::UserData,
            source: "t".into(),
            exists,
            newest: None,
            file_pattern: None,
        }
    }

    #[test]
    fn needs_fallback_rules() {
        assert!(!needs_fallback(true, &[]));
        assert!(!needs_fallback(false, &[cand(false), cand(true)]));
        assert!(needs_fallback(false, &[cand(false)]));
        assert!(needs_fallback(false, &[]));
    }

    fn prop(game: &str, dirs: usize) -> SaveProposals {
        SaveProposals {
            game_folder: game.into(),
            session_started: 100,
            found_at: 200,
            dirs: (0..dirs)
                .map(|i| ChangedDir {
                    path: PathBuf::from(format!("C:\\x\\{i}")),
                    created: true,
                    modified: 150,
                    location: SaveLocation::UserData,
                    score: 6,
                    rel: String::new(),
                })
                .collect(),
            truncated: false,
        }
    }

    #[test]
    fn proposals_store_replace_dismiss() {
        let t = tempdir().unwrap();
        let lib = t.path();
        assert!(load_proposals(lib).unwrap().is_empty());
        store_proposals(lib, prop("A", 1)).unwrap();
        store_proposals(lib, prop("B", 1)).unwrap();
        store_proposals(lib, prop("a", 2)).unwrap();
        store_proposals(lib, prop("C", 0)).unwrap();
        let all = load_proposals(lib).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            all.iter()
                .find(|p| p.game_folder == "a")
                .unwrap()
                .dirs
                .len(),
            2
        );
        dismiss_proposals(lib, "A").unwrap();
        let all = load_proposals(lib).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].game_folder, "B");
        let raw = fs::read_to_string(proposals_path(lib)).unwrap();
        assert!(raw.contains("gameFolder") && raw.contains("sessionStarted"));

        fs::write(proposals_path(lib), "{kapot").unwrap();
        assert!(store_proposals(lib, prop("D", 1)).is_err());
        assert!(dismiss_proposals(lib, "B").is_err());
        assert_eq!(fs::read_to_string(proposals_path(lib)).unwrap(), "{kapot");
    }

    #[test]
    fn proposals_never_set_override() {
        let t = tempdir().unwrap();
        let lib = t.path();
        let g = mk(lib, "common\\G");
        let manifest = g.join("game.json");
        fs::write(&manifest, "{\"title\":\"G\"}").unwrap();
        let before = fs::read(&manifest).unwrap();
        store_proposals(lib, prop("G", 2)).unwrap();
        dismiss_proposals(lib, "G").unwrap();
        assert_eq!(fs::read(&manifest).unwrap(), before);
    }
}
