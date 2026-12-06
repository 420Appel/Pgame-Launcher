//! Import pipeline, part 1: prepare. Extracts an archive to `staging\<id>\x`, analyses
//! it and links the found game(s) to the library. Writes only under staging;
//! `common\` is only read here. The placement itself lives in `place.rs`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::UNIX_EPOCH;

use super::matching::{
    ExistingGame, GameMatch, Identity, VersionDecision, decide_version, identify, load_existing,
    match_game, new_game_folder, new_version_folder,
};
use super::queue::{AttentionReason, ImportJob, JobState, PartStamp, UserAction};
use super::staging::{EXTRACT_OK, remove_staging, staging_dir};
use super::unpeel::{Analysis, FoundGame, analyze_as_one, analyze_staging, peel};
use crate::foldernames::unique_name;
use crate::fsops::{extended, is_within};
use crate::i18n::tr;
use crate::library::{newest_folder, version_root};
use crate::manifest::ManifestVersion;
use crate::model::Engine;
use crate::organizer::archives::split_archive_name;
use crate::scan::exe::is_helper_exe;
use crate::sevenzip::{ArchiveError, Extractor};

pub struct Env<'a> {
    pub lib: &'a Path,
    pub extractor: &'a dyn Extractor,
    pub free_space: &'a dyn Fn(&Path) -> io::Result<u64>,
    pub cancel: &'a AtomicBool,
    /// "2026-12-01"
    pub today: &'a str,
    pub now: i64,
    /// The user's own archive passwords (tried after the built-in site passwords).
    pub user_passwords: &'a [String],
    /// Move dragged archive files to `archive\` after a successful import (setting).
    pub move_dropped: bool,
    /// Are two paths on the same volume? (Injectable for tests.)
    pub same_volume: &'a dyn Fn(&Path, &Path) -> io::Result<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedItem {
    pub found: FoundGame,
    pub identity: Identity,
    pub target: Target,
    pub saves_from: Option<(PathBuf, Engine)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    NewGame {
        game_folder: String,
        version_folder: String,
    },
    NewVersion {
        game_folder: String,
        version_folder: String,
    },
    Replace {
        game_folder: String,
        version_folder: String,
    },
}

impl Target {
    pub fn game_folder(&self) -> &str {
        match self {
            Target::NewGame { game_folder, .. }
            | Target::NewVersion { game_folder, .. }
            | Target::Replace { game_folder, .. } => game_folder,
        }
    }
    pub fn version_folder(&self) -> &str {
        match self {
            Target::NewGame { version_folder, .. }
            | Target::NewVersion { version_folder, .. }
            | Target::Replace { version_folder, .. } => version_folder,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub items: Vec<PlannedItem>,
    pub extras: Vec<PathBuf>,
    pub staging: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PrepareOutcome {
    Ready(Prepared),
    Attention(AttentionReason),
    Cancelled,
}

fn failed(detail: impl Into<String>) -> AttentionReason {
    AttentionReason::Failed {
        detail: detail.into(),
    }
}

fn io_fail(e: io::Error) -> AttentionReason {
    failed(e.to_string())
}

fn is_file(p: &Path) -> bool {
    fs::metadata(extended(p)).is_ok_and(|m| m.is_file())
}

fn is_dir(p: &Path) -> bool {
    fs::metadata(extended(p)).is_ok_and(|m| m.is_dir())
}

/// (size, mtime in seconds), as the inbox watcher records it.
fn stat(p: &Path) -> Option<(u64, i64)> {
    let m = fs::metadata(extended(p)).ok()?;
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some((m.len(), mtime))
}

fn reason_of(e: ArchiveError) -> AttentionReason {
    match e {
        ArchiveError::PasswordRequired => AttentionReason::PasswordRequired,
        ArchiveError::WrongPassword => AttentionReason::WrongPassword,
        ArchiveError::Corrupt(detail) => AttentionReason::Corrupt { detail },
        ArchiveError::MissingVolume(detail) => AttentionReason::MissingVolume { detail },
        ArchiveError::NotAnArchive => AttentionReason::NotAnArchive,
        ArchiveError::Tool(detail) | ArchiveError::Other(detail) => {
            AttentionReason::SevenZip { detail }
        }
        ArchiveError::DiskFull => AttentionReason::NoSpace { needed: 0, free: 0 },
        ArchiveError::Cancelled => failed("Geannuleerd"),
    }
}

/// 7-Zip reports a missing part of a set as "not an archive"; the numbering of the parts
/// does give it away. Returns a description if there is a gap in the sequence.
pub fn missing_volume(parts: &[PartStamp]) -> Option<String> {
    let mut numbered: Vec<u64> = Vec::new();
    let mut zero_based: Vec<u64> = Vec::new();
    let mut one_based_z: Vec<u64> = Vec::new();
    for p in parts {
        let name = p.path.file_name()?.to_string_lossy().into_owned();
        let Some((_, chain)) = split_archive_name(&name) else {
            continue;
        };
        let l = chain.to_ascii_lowercase();
        let digits = |s: &str| s.parse::<u64>().ok();
        if let Some(n) = l
            .strip_prefix(".part")
            .and_then(|r| r.strip_suffix(".rar"))
            .and_then(digits)
        {
            numbered.push(n);
        } else if let Some(n) = l
            .strip_prefix(".7z.")
            .or_else(|| l.strip_prefix(".zip."))
            .and_then(digits)
        {
            numbered.push(n);
        } else if let Some(n) = l.strip_prefix(".r").and_then(digits) {
            zero_based.push(n);
        } else if let Some(n) = l.strip_prefix(".z").and_then(digits) {
            one_based_z.push(n);
        }
    }
    let gap = |mut v: Vec<u64>, first: u64| -> Option<u64> {
        if v.is_empty() {
            return None;
        }
        v.sort_unstable();
        v.dedup();
        (first..=*v.last()?).find(|n| !v.contains(n))
    };
    gap(numbered, 1)
        .or_else(|| gap(zero_based, 0))
        .or_else(|| gap(one_based_z, 1))
        .map(|n| tr("pipe.part_missing", &[("n", &n.to_string())]))
}

fn archive_stem(archive: &Path) -> String {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match split_archive_name(&name) {
        Some((stem, _)) => stem,
        None => archive
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or(name),
    }
}

fn last_component(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// Does the archive contain something that looks like a game (exe that is not a utility, html, package.nw)?
fn looks_like_game(entries: &[crate::sevenzip::ListEntry]) -> bool {
    entries.iter().filter(|e| !e.is_dir).any(|e| {
        let n = last_component(&e.path).to_lowercase();
        (n.ends_with(".exe") && !is_helper_exe(&n))
            || n.ends_with(".html")
            || n.ends_with(".htm")
            || n == "package.nw"
    })
}

fn extension_detail(entries: &[crate::sevenzip::ListEntry]) -> String {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for e in entries.iter().filter(|e| !e.is_dir) {
        let n = last_component(&e.path).to_lowercase();
        let ext = match n.rfind('.') {
            Some(i) => n[i..].to_string(),
            None => tr("pipe.no_extension", &[]),
        };
        *counts.entry(ext).or_default() += 1;
    }
    if counts.is_empty() {
        return tr("pipe.archive_empty", &[]);
    }
    let list: Vec<String> = counts
        .iter()
        .take(6)
        .map(|(e, n)| format!("{e} ×{n}"))
        .collect();
    tr("pipe.no_game_contains", &[("list", &list.join(", "))])
}

/// Tries the known passwords in order; the first one that works wins.
fn find_known_password(env: &Env, archive: &Path) -> Result<Option<String>, AttentionReason> {
    for k in super::passwords::candidates(env.user_passwords) {
        match env.extractor.check_password(archive, &k.password) {
            Ok(true) => return Ok(Some(k.password)),
            Ok(false) => {}
            Err(e) => return Err(reason_of(e)),
        }
    }
    Ok(None)
}

/// Steps 1–11. Writes only under `staging\<id>`.
pub fn prepare(
    job: &mut ImportJob,
    env: &Env,
    password: Option<&str>,
    report: &mut dyn FnMut(JobState, Option<u8>),
) -> PrepareOutcome {
    match prepare_inner(job, env, password, report) {
        Ok(o) => o,
        Err(reason) => PrepareOutcome::Attention(reason),
    }
}

fn prepare_inner(
    job: &mut ImportJob,
    env: &Env,
    password: Option<&str>,
    report: &mut dyn FnMut(JobState, Option<u8>),
) -> Result<PrepareOutcome, AttentionReason> {
    let lib = env.lib;
    // 1. Source files unchanged?
    for p in &job.parts {
        match stat(&p.path) {
            Some((size, mtime)) if size == p.size && mtime == p.mtime => {}
            _ => {
                job.staging_kept = false;
                return Err(AttentionReason::SourceChanged);
            }
        }
    }
    if let Some(detail) = missing_volume(&job.parts) {
        return Err(AttentionReason::MissingVolume { detail });
    }
    // 2. Library.
    let common = lib.join("common");
    if !is_dir(&common) {
        return Err(failed(tr("pipe.not_organized", &[])));
    }
    let staging =
        staging_dir(lib, &job.id).ok_or_else(|| failed(tr("pipe.invalid_import_id", &[])))?;
    let x = staging.join("x");
    let archive = job.archive.clone();

    // 3. Check.
    job.state = JobState::Checking;
    job.progress = None;
    report(JobState::Checking, None);
    let first = env.extractor.list(&archive, password);
    let needs_password = password.is_none()
        && match &first {
            Ok(l) => l.any_encrypted,
            Err(e) => *e == ArchiveError::PasswordRequired,
        };
    // A known site password that works applies for the rest of the job, just as if the user
    // had typed it (in memory only).
    let auto = if needs_password {
        match find_known_password(env, &archive)? {
            Some(p) => Some(p),
            None => return Err(AttentionReason::PasswordRequired),
        }
    } else {
        None
    };
    let password = auto.as_deref().or(password);
    let listing = if auto.is_some() {
        env.extractor.list(&archive, password)
    } else {
        first
    }
    .map_err(reason_of)?;
    // 4. Pre-check "no game".
    let skip_check =
        extract_anyway(job) || matches!(job.decision, Some(UserAction::AsNewGame { .. }));
    if !skip_check && !looks_like_game(&listing.entries) {
        return Err(AttentionReason::NotAGame {
            detail: extension_detail(&listing.entries),
            extracted: false,
        });
    }
    // 5. Space.
    let needed = (2 * job.total_bytes).max(listing.unpacked_bytes);
    let free = (env.free_space)(lib).map_err(io_fail)?;
    if free < needed {
        return Err(AttentionReason::NoSpace { needed, free });
    }
    // 6. Test.
    match env
        .extractor
        .test(&archive, password, env.cancel, &mut |p| {
            job.progress = Some(p);
            report(JobState::Checking, Some(p));
        }) {
        Ok(()) => {}
        Err(ArchiveError::Cancelled) => return Ok(PrepareOutcome::Cancelled),
        Err(ArchiveError::DiskFull) => return Err(AttentionReason::NoSpace { needed, free }),
        Err(e) => return Err(reason_of(e)),
    }
    job.progress = Some(100);
    report(JobState::Checking, Some(100));

    // 7. Extract.
    job.state = JobState::Extracting;
    job.progress = Some(0);
    report(JobState::Extracting, Some(0));
    // Reuse only after a fully successful extraction (marker), never after an aborted one.
    let marker = staging.join(EXTRACT_OK);
    let reuse = job.staging_kept && is_dir(&x) && is_file(&marker);
    if !reuse {
        // Never extract into a folder with leftovers.
        remove_staging(lib, &job.id).map_err(|e| {
            failed(tr(
                "pipe.staging_cleanup_failed",
                &[("error", &e.to_string())],
            ))
        })?;
        fs::create_dir_all(extended(&x)).map_err(io_fail)?;
        let r = env
            .extractor
            .extract(&archive, &x, password, env.cancel, &mut |p| {
                job.progress = Some(p);
                report(JobState::Extracting, Some(p));
            });
        match r {
            Ok(()) => {
                // Only now is the extraction complete.
                if let Err(e) = fs::write(extended(&marker), b"ok") {
                    let _ = remove_staging(lib, &job.id);
                    job.staging_kept = false;
                    return Err(io_fail(e));
                }
                // For small archives 7-Zip does not report 100%.
                job.progress = Some(100);
                report(JobState::Extracting, Some(100));
            }
            Err(e) => {
                let _ = remove_staging(lib, &job.id);
                job.staging_kept = false;
                return match e {
                    ArchiveError::Cancelled => Ok(PrepareOutcome::Cancelled),
                    ArchiveError::DiskFull => Err(AttentionReason::NoSpace {
                        needed,
                        free: (env.free_space)(lib).unwrap_or(0),
                    }),
                    other => Err(reason_of(other)),
                };
            }
        }
    }

    // From here on there is extracted content that stays around when attention is needed.
    match analyse_and_link(job, &common, &staging, &x) {
        Ok(p) => {
            job.staging_kept = false;
            Ok(PrepareOutcome::Ready(p))
        }
        Err(reason) => {
            job.staging_kept = is_dir(&x);
            Err(reason)
        }
    }
}

fn extract_anyway(job: &ImportJob) -> bool {
    [&job.analysis_choice, &job.decision]
        .iter()
        .any(|d| matches!(d, Some(UserAction::ExtractAnyway)))
}

fn as_one_game(job: &ImportJob) -> bool {
    [&job.analysis_choice, &job.decision]
        .iter()
        .any(|d| matches!(d, Some(UserAction::AsOneGame)))
}

/// One normal path component (no separators, `.`/`..`, drive letter or control characters).
pub(crate) fn safe_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| (c as u32) < 0x20)
        && Path::new(name).components().count() == 1
        && matches!(
            Path::new(name).components().next(),
            Some(std::path::Component::Normal(_))
        )
}

struct Cand {
    found: FoundGame,
    identity: Identity,
}

fn analyse_and_link(
    job: &ImportJob,
    common: &Path,
    staging: &Path,
    x: &Path,
) -> Result<Prepared, AttentionReason> {
    // 8. Analysis.
    let (games, extras) = match as_one_game(job).then_some(()) {
        Some(()) => {
            let g = analyze_as_one(x).map_err(io_fail)?;
            let extras = peel(x).map_err(io_fail)?.1;
            (vec![g], extras)
        }
        None => match analyze_staging(x).map_err(io_fail)? {
            Analysis::Games { games, extras } => (games, extras),
            Analysis::NotAGame { detail } => {
                if matches!(job.decision, Some(UserAction::AsNewGame { .. })) {
                    let g = analyze_as_one(x).map_err(io_fail)?;
                    let extras = peel(x).map_err(io_fail)?.1;
                    (vec![g], extras)
                } else {
                    return Err(AttentionReason::NotAGame {
                        detail,
                        extracted: true,
                    });
                }
            }
            Analysis::Unclear { unknown, .. } => {
                return Err(AttentionReason::Unclear {
                    items: unknown
                        .iter()
                        .map(|p| {
                            p.strip_prefix(x)
                                .unwrap_or(p)
                                .to_string_lossy()
                                .into_owned()
                        })
                        .collect(),
                });
            }
        },
    };

    // 9. Linking.
    let stem = archive_stem(&job.archive);
    let single = games.len() == 1;
    let mut cands: Vec<Cand> = games
        .into_iter()
        .map(|g| Cand {
            identity: identify(&stem, &g, single),
            found: g,
        })
        .collect();
    let mut force_new = false;
    if single && let Some(UserAction::AsNewGame { title }) = &job.decision {
        cands[0].identity.title = title.trim().to_string();
        force_new = true;
    }
    cands.sort_by_key(|c| c.identity.title.to_lowercase());

    let (existing, problems) = load_existing(common).map_err(io_fail)?;
    let mut taken_games: HashSet<String> = fs::read_dir(extended(common))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let mut taken_versions: HashMap<String, HashSet<String>> = HashMap::new();
    let mut replaced: HashSet<(String, String)> = HashSet::new();
    let mut items = Vec::new();

    // With multiple games, `AsNewGame` applies to the games that asked for a decision
    // (ambiguous or broken game.json): the first gets the given title, the others
    // their own title with a sequence number. This way the choice is never silently ignored.
    let new_title = match &job.decision {
        Some(UserAction::AsNewGame { title }) => Some(title.trim().to_string()),
        _ => None,
    };
    let mut new_title_used = false;
    for mut c in cands {
        let m = if force_new {
            GameMatch::New
        } else {
            let mut force_here = |c: &mut Cand| -> bool {
                let Some(t) = &new_title else { return false };
                if !new_title_used {
                    c.identity.title = t.clone();
                    new_title_used = true;
                }
                true
            };
            match match_game(&c.identity, &existing, &problems) {
                GameMatch::Ambiguous(candidates) => match &job.decision {
                    Some(UserAction::LinkToGame { game }) => {
                        GameMatch::Existing(resolve_link(game, common, &existing)?)
                    }
                    _ if force_here(&mut c) => GameMatch::New,
                    _ => return Err(AttentionReason::AmbiguousGame { candidates }),
                },
                GameMatch::CorruptManifest(game) => {
                    if force_here(&mut c) {
                        GameMatch::New
                    } else {
                        return Err(AttentionReason::CorruptManifest { game });
                    }
                }
                other => other,
            }
        };
        let item = match m {
            GameMatch::New => {
                let base = new_game_folder(&c.identity.title, common).map_err(io_fail)?;
                let (game_folder, _) = unique_name(&base, &mut taken_games);
                let (version_folder, _) = new_version_folder(&c.identity, &mut HashSet::new());
                taken_versions.insert(
                    game_folder.to_lowercase(),
                    HashSet::from([version_folder.to_lowercase()]),
                );
                PlannedItem {
                    target: Target::NewGame {
                        game_folder,
                        version_folder,
                    },
                    saves_from: None,
                    found: c.found,
                    identity: c.identity,
                }
            }
            GameMatch::Existing(i) => {
                link_existing(job, &existing[i], c, &mut taken_versions, &mut replaced)?
            }
            GameMatch::Ambiguous(_) | GameMatch::CorruptManifest(_) => unreachable!(),
        };
        items.push(item);
    }
    Ok(Prepared {
        items,
        extras,
        staging: staging.to_path_buf(),
    })
}

fn resolve_link(
    game: &str,
    common: &Path,
    existing: &[ExistingGame],
) -> Result<usize, AttentionReason> {
    let g = game.trim();
    if g.is_empty() || g.contains(['/', '\\', ':']) || g == ".." || g == "." {
        return Err(failed(tr("queue.invalid_game_folder", &[])));
    }
    let want = g.to_lowercase();
    existing
        .iter()
        .position(|e| e.folder_name.to_lowercase() == want && is_within(&e.dir, common))
        .ok_or_else(|| failed(tr("pipe.game_folder_missing", &[("game", g)])))
}

fn seed_taken(g: &ExistingGame) -> HashSet<String> {
    let mut taken: HashSet<String> = g
        .manifest
        .versions
        .iter()
        .map(|v| v.folder.to_lowercase())
        .collect();
    if let Ok(rd) = fs::read_dir(extended(&g.dir)) {
        taken.extend(
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase()),
        );
    }
    taken
}

/// Validates a version folder from game.json (one normal component, inside the game folder).
fn checked_version_dir(g: &ExistingGame, folder: &str) -> Result<PathBuf, AttentionReason> {
    let dir = g.dir.join(folder);
    if !safe_component(folder) || !is_within(&dir, &g.dir) {
        return Err(failed(tr(
            "pipe.invalid_version_folder",
            &[("folder", folder), ("game", &g.folder_name)],
        )));
    }
    Ok(dir)
}

type SavesFrom = Option<(PathBuf, Engine)>;

fn saves_for(g: &ExistingGame, v: &ManifestVersion) -> Result<SavesFrom, AttentionReason> {
    let dir = checked_version_dir(g, &v.folder)?;
    Ok(version_root(&dir).map(|r| (r, v.engine)))
}

fn link_existing(
    job: &ImportJob,
    g: &ExistingGame,
    c: Cand,
    taken_versions: &mut HashMap<String, HashSet<String>>,
    replaced: &mut HashSet<(String, String)>,
) -> Result<PlannedItem, AttentionReason> {
    let key = g.folder_name.to_lowercase();
    let taken = taken_versions
        .entry(key.clone())
        .or_insert_with(|| seed_taken(g));
    let game_folder = g.folder_name.clone();
    let new_version = |version_folder: String, c: Cand| -> Result<PlannedItem, AttentionReason> {
        let saves_from = match newest_folder(&g.manifest) {
            Some(v) => saves_for(g, v)?,
            None => None,
        };
        Ok(PlannedItem {
            saves_from,
            target: Target::NewVersion {
                game_folder: game_folder.clone(),
                version_folder,
            },
            found: c.found,
            identity: c.identity,
        })
    };
    let decision = decide_version(&c.identity, g, &c.found.unit);
    let (same, folder) = match decision {
        VersionDecision::NewVersion { folder } => {
            let (f, _) = unique_name(&folder, taken);
            return new_version(f, c);
        }
        VersionDecision::SameVersion { folder } => (true, folder),
        VersionDecision::UnknownVersion { folder } => (false, folder),
    };
    match &job.decision {
        Some(UserAction::AsSeparateVersion) => {
            let (f, _) = new_version_folder(&c.identity, taken);
            new_version(f, c)
        }
        Some(UserAction::Replace) => {
            let target_folder = if same {
                folder
            } else {
                let unknown: Vec<&ManifestVersion> = g
                    .manifest
                    .versions
                    .iter()
                    .filter(|v| v.version.is_none())
                    .collect();
                match unknown.as_slice() {
                    [one] => one.folder.clone(),
                    _ => {
                        return Err(failed(tr("pipe.replace_unknown", &[])));
                    }
                }
            };
            let entry = g
                .manifest
                .versions
                .iter()
                .find(|v| v.folder == target_folder)
                .ok_or_else(|| failed(tr("pipe.replace_not_in_manifest", &[])))?;
            if !replaced.insert((key, target_folder.to_lowercase())) {
                return Err(failed(tr("pipe.replace_twice", &[])));
            }
            checked_version_dir(g, &target_folder)?;
            Ok(PlannedItem {
                saves_from: saves_for(g, entry)?,
                target: Target::Replace {
                    game_folder,
                    version_folder: target_folder,
                },
                found: c.found,
                identity: c.identity,
            })
        }
        _ => {
            if same {
                Err(AttentionReason::SameVersion {
                    game: game_folder,
                    folder,
                })
            } else {
                let first_unknown = g
                    .manifest
                    .versions
                    .iter()
                    .find(|v| v.version.is_none())
                    .map(|v| v.folder.clone())
                    .unwrap_or(folder);
                Err(AttentionReason::UnknownVersion {
                    game: game_folder,
                    folder: first_unknown,
                })
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use crate::fixtures::{import_fake_archives, make_import_library};
    use crate::import::place::place_job;
    use crate::import::queue::Queue;
    use crate::sevenzip::FakeExtractor;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub const TODAY: &str = "2026-12-01";
    static N: AtomicU32 = AtomicU32::new(1);

    pub struct Lab {
        pub _t: tempfile::TempDir,
        pub root: PathBuf,
        pub lib: PathBuf,
        pub ex: FakeExtractor,
        pub cancel: AtomicBool,
        pub user_pw: Vec<String>,
        pub move_dropped: bool,
        /// Test: pretend source and library are on different drives.
        pub other_volume: bool,
    }

    pub fn lab() -> Lab {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let lib = root.join("lib");
        make_import_library(&lib);
        Lab {
            _t: t,
            root,
            lib,
            ex: import_fake_archives(),
            cancel: AtomicBool::new(false),
            user_pw: Vec::new(),
            move_dropped: true,
            other_volume: false,
        }
    }

    pub fn snap(dir: &Path) -> Vec<(String, Vec<u8>)> {
        fn go(base: &Path, d: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            if let Ok(rd) = fs::read_dir(d) {
                for e in rd.flatten() {
                    let p = e.path();
                    let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                    if p.is_dir() {
                        out.push((rel, b"<dir>".to_vec()));
                        go(base, &p, out);
                    } else {
                        out.push((rel, fs::read(&p).unwrap_or_default()));
                    }
                }
            }
        }
        let mut v = Vec::new();
        go(dir, dir, &mut v);
        v.sort();
        v
    }

    pub fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    impl Lab {
        pub fn inbox(&self, name: &str) -> PathBuf {
            self.lib.join("inbox").join(name)
        }

        pub fn put_archive(&self, name: &str) {
            fs::create_dir_all(self.lib.join("inbox")).unwrap();
            fs::write(self.inbox(name), name).unwrap();
        }

        pub fn job_at(&self, path: &Path, external: bool) -> ImportJob {
            let (size, mtime) = stat(path).expect("archief bestaat");
            let n = N.fetch_add(1, Ordering::SeqCst);
            let mut q = Queue::default();
            q.enqueue(
                vec![PartStamp {
                    path: path.to_path_buf(),
                    size,
                    mtime,
                }],
                external,
                format!("20261201-120000-{n:04x}"),
                1,
            );
            q.jobs.remove(0)
        }

        pub fn job(&self, name: &str) -> ImportJob {
            self.job_at(&self.inbox(name), false)
        }

        pub fn with_env<R>(&self, free: u64, f: impl FnOnce(&Env) -> R) -> R {
            let free_fn = move |_: &Path| -> io::Result<u64> { Ok(free) };
            let env = Env {
                lib: &self.lib,
                extractor: &self.ex,
                free_space: &free_fn,
                cancel: &self.cancel,
                today: TODAY,
                now: 100,
                user_passwords: &self.user_pw,
                move_dropped: self.move_dropped,
                same_volume: &|a: &Path, b: &Path| {
                    if self.other_volume {
                        Ok(false)
                    } else {
                        crate::fsops::same_volume(a, b)
                    }
                },
            };
            f(&env)
        }

        pub fn prep(&self, job: &mut ImportJob, pw: Option<&str>, free: u64) -> PrepareOutcome {
            self.with_env(free, |env| prepare(job, env, pw, &mut |_, _| {}))
        }

        /// Like the worker: prepare, then place (or put the attention/cancellation on the job).
        pub fn run(&self, job: &mut ImportJob, pw: Option<&str>, free: u64) -> PrepareOutcome {
            let out = self.prep(job, pw, free);
            match &out {
                PrepareOutcome::Ready(p) => {
                    job.state = JobState::Placing;
                    self.with_env(free, |env| place_job(job, p, env));
                }
                PrepareOutcome::Attention(r) => {
                    job.state = JobState::Attention;
                    job.attention = Some(r.clone());
                }
                PrepareOutcome::Cancelled => job.state = JobState::Waiting,
            }
            out
        }

        pub fn act(&self, job: &mut ImportJob, a: UserAction) -> Option<String> {
            let mut q = Queue {
                schema: 1,
                jobs: vec![job.clone()],
            };
            let pw = q.apply_action(&job.id, a, 5).unwrap();
            *job = q.jobs.remove(0);
            pw
        }

        pub fn calls(&self) -> Vec<String> {
            self.ex.calls.lock().unwrap().clone()
        }

        pub fn staging(&self, job: &ImportJob) -> PathBuf {
            self.lib.join("staging").join(&job.id)
        }

        pub fn manifest(&self, game: &str) -> crate::manifest::GameManifest {
            crate::manifest::read_manifest(&self.lib.join("common").join(game))
                .unwrap()
                .unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;
    use std::sync::atomic::Ordering;

    fn ps(name: &str) -> PartStamp {
        PartStamp {
            path: PathBuf::from(format!("C:\\inbox\\{name}")),
            size: 1,
            mtime: 1,
        }
    }

    #[test]
    fn missing_volume_numbering() {
        assert!(missing_volume(&[ps("A.part1.rar"), ps("A.part2.rar")]).is_none());
        let m = missing_volume(&[ps("A.part1.rar"), ps("A.part3.rar")]).unwrap();
        assert!(m.contains('2'));
        assert!(missing_volume(&[ps("A.part2.rar")]).is_some());
        assert!(missing_volume(&[ps("A.7z.001"), ps("A.7z.003")]).is_some());
        assert!(missing_volume(&[ps("A.rar"), ps("A.r00"), ps("A.r02")]).is_some());
        assert!(missing_volume(&[ps("A.rar"), ps("A.r00"), ps("A.r01")]).is_none());
        assert!(missing_volume(&[ps("A.zip")]).is_none());
    }

    #[test]
    fn link_target_is_validated() {
        let t = tempfile::tempdir().unwrap();
        for bad in ["..", "a\\b", "a/b", "C:x", ""] {
            assert!(resolve_link(bad, t.path(), &[]).is_err(), "{bad}");
        }
        assert!(resolve_link("Bestaat niet", t.path(), &[]).is_err());
    }

    #[test]
    fn imports_real_world_trio() {
        let lab = lab();
        let old = lab
            .lib
            .join("common/Gladiator Who Fucks/Gladiator_Who_Fucks-pc");
        let old_snap = snap(&old);
        let id_before = lab.manifest("Gladiator Who Fucks").id;

        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let g = lab.lib.join("common/Gladiator Who Fucks");
        assert!(g.join("0.9/Gladiator Who Fucks.exe").exists());
        assert_eq!(
            fs::read_to_string(g.join("0.9/game/saves/1-1-LT1.save")).unwrap(),
            "nieuw"
        );
        assert_eq!(
            fs::read_to_string(g.join("0.9/game/saves/2-1-LT1.save")).unwrap(),
            "oud2"
        );
        assert_eq!(snap(&old), old_snap);
        assert!(g.join("_attachments/README.txt").exists());
        let m = lab.manifest("Gladiator Who Fucks");
        assert_eq!(m.versions.len(), 2);
        assert_eq!(m.id, id_before);
        let v = m.versions.iter().find(|v| v.folder == "0.9").unwrap();
        assert_eq!(v.version.as_deref(), Some("0.9"));
        assert_eq!(
            v.source_archive.as_deref(),
            Some("archive\\2026-12-01\\Gladiator Who Fucks v0.9.rar")
        );
        assert!(v.file_count.is_some());
        assert!(
            lab.lib
                .join("archive/2026-12-01/Gladiator Who Fucks v0.9.rar")
                .exists()
        );
        assert!(!lab.inbox("Gladiator Who Fucks v0.9.rar").exists());
        assert!(!lab.staging(&job).exists());
        let r = job.result.as_ref().unwrap();
        assert_eq!(r.placed[0].saves_copied, 1);
        assert_eq!(r.placed[0].saves_skipped, 1);

        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(
            lab.lib
                .join("common/TameIt2/0.13.0.239/TameIt2.exe")
                .exists()
        );
        let note = job.result.as_ref().unwrap().placed[0]
            .saves_note
            .clone()
            .unwrap();
        assert!(note.contains("buiten de gamemap"), "{note}");

        let before = names(&lab.lib.join("common"));
        let mut job = lab.job("pdf-pages-to-jpg.zip");
        let out = lab.run(&mut job, None, 1 << 40);
        assert!(matches!(
            out,
            PrepareOutcome::Attention(AttentionReason::NotAGame {
                extracted: false,
                ..
            })
        ));
        assert!(
            !lab.calls()
                .iter()
                .any(|c| c == "extract pdf-pages-to-jpg.zip")
        );
        assert!(!lab.staging(&job).exists());
        assert!(lab.inbox("pdf-pages-to-jpg.zip").exists());
        assert_eq!(names(&lab.lib.join("common")), before);
    }

    #[test]
    fn not_a_game_goes_to_attention() {
        let lab = lab();
        let mut job = lab.job("pdf-pages-to-jpg.zip");
        job.decision = Some(UserAction::ExtractAnyway);
        let out = lab.run(&mut job, None, 1 << 40);
        assert!(matches!(
            out,
            PrepareOutcome::Attention(AttentionReason::NotAGame {
                extracted: true,
                ..
            })
        ));
        assert!(job.staging_kept);
        assert!(lab.staging(&job).join("x").exists());
        lab.act(&mut job, UserAction::Skip);
        assert_eq!(job.state, JobState::Skipped);
        remove_staging(&lab.lib, &job.id).unwrap();
        assert!(!lab.staging(&job).exists());
        assert!(lab.inbox("pdf-pages-to-jpg.zip").exists());
    }

    #[test]
    fn deep_nesting_new_game() {
        let lab = lab();
        lab.put_archive("satani_kasumi_cant_live_without_you-v1.12.zip");
        let mut job = lab.job("satani_kasumi_cant_live_without_you-v1.12.zip");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let g = lab.lib.join("common/Satani Kasumi cant Live Without You");
        assert!(
            g.join("1.12/Game.exe").exists(),
            "{:?}",
            names(&lab.lib.join("common"))
        );
        assert!(g.join("_attachments/readme.txt").exists());
    }

    #[test]
    fn twin_pack_two_games() {
        let lab = lab();
        lab.put_archive("twin pack.zip");
        let mut job = lab.job("twin pack.zip");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let c = lab.lib.join("common");
        assert!(c.join("GameA").is_dir() && c.join("GameB/2/GameB.exe").exists());
        assert!(c.join("GameA/_attachments/Manual.pdf").exists());
        assert_eq!(job.result.as_ref().unwrap().placed.len(), 2);
    }

    #[test]
    fn password_then_retry_with_password() {
        let lab = lab();
        lab.put_archive("geheim.7z");
        let mut job = lab.job("geheim.7z");
        let out = lab.run(&mut job, None, 1 << 40);
        assert_eq!(
            out,
            PrepareOutcome::Attention(AttentionReason::PasswordRequired)
        );
        let pw = lab
            .act(
                &mut job,
                UserAction::Password {
                    password: "geheim".into(),
                },
            )
            .unwrap();
        lab.run(&mut job, Some(&pw), 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let q = crate::import::queue::Queue {
            schema: 1,
            jobs: vec![job.clone()],
        };
        q.save(&lab.lib).unwrap();
        fn all_text(dir: &Path, out: &mut String) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    all_text(&p, out);
                } else {
                    out.push_str(&String::from_utf8_lossy(&fs::read(&p).unwrap()));
                }
            }
        }
        let mut text = String::new();
        all_text(&lab.lib.join(".launcher"), &mut text);
        // The game's title happens to be called "geheim" too; the password itself must not appear anywhere as a
        // password.
        assert!(!text.to_lowercase().contains("password"), "{text}");
    }

    fn persisted_text(lab: &Lab, job: &ImportJob) -> String {
        let q = crate::import::queue::Queue {
            schema: 1,
            jobs: vec![job.clone()],
        };
        q.save(&lab.lib).unwrap();
        fn all_text(dir: &Path, out: &mut String) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    all_text(&p, out);
                } else {
                    out.push_str(&String::from_utf8_lossy(&fs::read(&p).unwrap()));
                }
            }
        }
        let mut text = String::new();
        all_text(&lab.lib.join(".launcher"), &mut text);
        text
    }

    #[test]
    fn known_site_password_is_found_automatically() {
        for name in ["site pw.7z", "site pw plain.zip"] {
            let lab = lab();
            lab.put_archive(name);
            let mut job = lab.job(name);
            lab.run(&mut job, None, 1 << 40);
            assert_eq!(job.state, JobState::Done, "{name}: {:?}", job.attention);
            let text = persisted_text(&lab, &job);
            for (p, _) in crate::import::passwords::BUILTIN {
                assert!(!text.contains(p), "{name}: {p} in {text}");
            }
        }
    }

    #[test]
    fn no_known_password_matches_asks_the_user() {
        let lab = lab();
        lab.put_archive("geheim.7z");
        let mut job = lab.job("geheim.7z");
        let out = lab.run(&mut job, None, 1 << 40);
        assert_eq!(
            out,
            PrepareOutcome::Attention(AttentionReason::PasswordRequired)
        );
        let checks = lab
            .calls()
            .iter()
            .filter(|c| c.starts_with("check"))
            .count();
        assert_eq!(checks, crate::import::passwords::BUILTIN.len());
    }

    #[test]
    fn user_passwords_are_tried_after_the_builtin_ones() {
        let mut lab = lab();
        lab.put_archive("own pw.7z");
        let mut job = lab.job("own pw.7z");
        let out = lab.run(&mut job, None, 1 << 40);
        assert_eq!(
            out,
            PrepareOutcome::Attention(AttentionReason::PasswordRequired)
        );
        lab.user_pw = vec!["mijn eigen".into()];
        let mut job = lab.job("own pw.7z");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let text = persisted_text(&lab, &job);
        assert!(!text.contains("mijn eigen"), "{text}");
    }

    #[test]
    fn corrupt_is_attention() {
        let lab = lab();
        lab.put_archive("kapot.zip");
        let mut job = lab.job("kapot.zip");
        let out = lab.run(&mut job, None, 1 << 40);
        match out {
            PrepareOutcome::Attention(AttentionReason::Corrupt { detail }) => {
                assert!(detail.contains("CRC"))
            }
            o => panic!("{o:?}"),
        }
        assert!(!lab.staging(&job).exists());
        assert!(lab.inbox("kapot.zip").exists());
    }

    #[test]
    fn no_space_is_attention() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let total = job.total_bytes;
        let out = lab.run(&mut job, None, 10);
        match out {
            PrepareOutcome::Attention(AttentionReason::NoSpace { needed, free }) => {
                assert!(needed >= 2 * total);
                assert_eq!(free, 10);
            }
            o => panic!("{o:?}"),
        }
        assert!(
            !lab.calls()
                .iter()
                .any(|c| c.starts_with("test") || c.starts_with("extract"))
        );
    }

    fn import_tameit(lab: &Lab) -> ImportJob {
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        job
    }

    #[test]
    fn same_version_asks_then_separate() {
        let lab = lab();
        import_tameit(&lab);
        lab.put_archive("TameIt2-prod-PC-0.13.0.239.7z");
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        let out = lab.run(&mut job, None, 1 << 40);
        assert_eq!(
            out,
            PrepareOutcome::Attention(AttentionReason::SameVersion {
                game: "TameIt2".into(),
                folder: "0.13.0.239".into()
            })
        );
        assert!(job.staging_kept);
        lab.act(&mut job, UserAction::AsSeparateVersion);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(
            lab.lib
                .join("common/TameIt2/0.13.0.239 (2)/TameIt2.exe")
                .exists()
        );
    }

    #[test]
    fn replace_keeps_old_version_in_archive() {
        let mut lab = lab();
        import_tameit(&lab);
        lab.put_archive("TameIt2-prod-PC-0.13.0.239.7z");
        lab.ex
            .archives
            .get_mut("tameit2-prod-pc-0.13.0.239.7z")
            .unwrap()
            .files[0]
            .1 = b"NEW".to_vec();
        let old = snap(&lab.lib.join("common/TameIt2/0.13.0.239"));
        let mut job = lab.job("TameIt2-prod-PC-0.13.0.239.7z");
        lab.run(&mut job, None, 1 << 40);
        assert!(matches!(
            job.attention,
            Some(AttentionReason::SameVersion { .. })
        ));
        lab.act(&mut job, UserAction::Replace);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        let v = lab.lib.join("common/TameIt2/0.13.0.239");
        assert_eq!(fs::read_to_string(v.join("TameIt2.exe")).unwrap(), "NEW");
        assert_eq!(
            snap(
                &lab.lib
                    .join("archive/2026-12-01/_replaced/TameIt2/0.13.0.239")
            ),
            old
        );
        let m = lab.manifest("TameIt2");
        assert_eq!(
            m.versions
                .iter()
                .filter(|v| v.folder == "0.13.0.239")
                .count(),
            1
        );
    }

    #[test]
    fn stale_staging_is_removed_before_extract() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let x = lab.staging(&job).join("x");
        fs::create_dir_all(&x).unwrap();
        fs::write(x.join("stale.txt"), "oud").unwrap();
        let out = lab.prep(&mut job, None, 1 << 40);
        assert!(matches!(out, PrepareOutcome::Ready(_)), "{out:?}");
        assert!(!x.join("stale.txt").exists());
    }

    #[test]
    fn staging_is_reused_only_with_completion_marker() {
        let lab = lab();
        // Without a marker (interrupted extraction) it is extracted again, even if
        // `staging_kept` is on.
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        job.staging_kept = true;
        let x = lab.staging(&job).join("x");
        fs::create_dir_all(&x).unwrap();
        fs::write(x.join("half.txt"), "half").unwrap();
        let out = lab.prep(&mut job, None, 1 << 40);
        assert!(matches!(out, PrepareOutcome::Ready(_)), "{out:?}");
        assert!(!x.join("half.txt").exists());
        assert!(lab.staging(&job).join(EXTRACT_OK).is_file());

        // A failed analysis leaves staging with a marker; it is then reused.
        let mut job = lab.job("pdf-pages-to-jpg.zip");
        job.decision = Some(UserAction::ExtractAnyway);
        let out = lab.prep(&mut job, None, 1 << 40);
        assert!(matches!(out, PrepareOutcome::Attention(_)), "{out:?}");
        assert!(job.staging_kept);
        let st = lab.staging(&job);
        assert!(st.join(EXTRACT_OK).is_file());
        fs::write(st.join("x").join("eigen.txt"), "blijft").unwrap();
        lab.prep(&mut job, None, 1 << 40);
        assert!(
            st.join("x").join("eigen.txt").exists(),
            "staging hergebruikt"
        );
        // Marker gone: never reuse, not even with `staging_kept`.
        fs::remove_file(st.join(EXTRACT_OK)).unwrap();
        job.staging_kept = true;
        lab.prep(&mut job, None, 1 << 40);
        assert!(
            !st.join("x").join("eigen.txt").exists(),
            "opnieuw uitgepakt"
        );
    }

    #[test]
    fn cancel_during_extract() {
        let lab = lab();
        let before = names(&lab.lib.join("common"));
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        let out = lab.with_env(1 << 40, |env| {
            prepare(&mut job, env, None, &mut |st, p| {
                if st == JobState::Extracting && p.is_some_and(|p| p > 0 && p < 100) {
                    env.cancel.store(true, Ordering::SeqCst);
                }
            })
        });
        assert_eq!(out, PrepareOutcome::Cancelled);
        assert!(!lab.staging(&job).exists());
        assert_eq!(names(&lab.lib.join("common")), before);
        assert!(lab.inbox("Gladiator Who Fucks v0.9.rar").exists());
    }

    #[test]
    fn source_changed_resets_staging_kept() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        job.staging_kept = true;
        fs::write(lab.inbox("Gladiator Who Fucks v0.9.rar"), "heel anders").unwrap();
        lab.prep(&mut job, None, 1 << 40);
        assert!(!job.staging_kept);
    }

    #[test]
    fn analysis_choice_survives_version_decision() {
        let lab = lab();
        lab.put_archive("twin pack.zip");
        let mut job = lab.job("twin pack.zip");
        job.analysis_choice = Some(UserAction::AsOneGame);
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(lab.lib.join("common/twin pack").is_dir());
        lab.put_archive("twin pack.zip");
        let mut job = lab.job("twin pack.zip");
        job.analysis_choice = Some(UserAction::AsOneGame);
        lab.run(&mut job, None, 1 << 40);
        assert!(
            matches!(job.attention, Some(AttentionReason::SameVersion { .. })),
            "{:?}",
            job.attention
        );
        // A later decision must not overwrite the analysis choice (otherwise Unclear again).
        lab.act(&mut job, UserAction::Replace);
        assert_eq!(job.analysis_choice, Some(UserAction::AsOneGame));
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(!lab.lib.join("common/GameA").exists());
    }

    #[test]
    fn extract_anyway_then_as_new_game() {
        let lab = lab();
        let mut job = lab.job("pdf-pages-to-jpg.zip");
        lab.run(&mut job, None, 1 << 40);
        lab.act(&mut job, UserAction::ExtractAnyway);
        lab.run(&mut job, None, 1 << 40);
        assert!(matches!(
            job.attention,
            Some(AttentionReason::NotAGame {
                extracted: true,
                ..
            })
        ));
        lab.act(
            &mut job,
            UserAction::AsNewGame {
                title: "PDF Pagina's".into(),
            },
        );
        assert_eq!(job.analysis_choice, Some(UserAction::ExtractAnyway));
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(lab.lib.join("common/PDF Pagina's").is_dir());
    }

    #[test]
    fn as_new_game_applies_to_ambiguous_item_of_multi_game_archive() {
        use crate::fixtures::game_json;
        let lab = lab();
        for (dir, id) in [("GameA one", "aaaaaaaa-1"), ("GameA two", "aaaaaaaa-2")] {
            let d = lab.lib.join("common").join(dir);
            fs::create_dir_all(&d).unwrap();
            fs::write(
                d.join("game.json"),
                game_json(id, "GameA", "x", crate::model::Engine::Unknown),
            )
            .unwrap();
        }
        lab.put_archive("twin pack.zip");
        let mut job = lab.job("twin pack.zip");
        let out = lab.run(&mut job, None, 1 << 40);
        assert!(
            matches!(
                out,
                PrepareOutcome::Attention(AttentionReason::AmbiguousGame { .. })
            ),
            "{out:?}"
        );
        lab.act(
            &mut job,
            UserAction::AsNewGame {
                title: "GameA Remake".into(),
            },
        );
        lab.run(&mut job, None, 1 << 40);
        assert_eq!(job.state, JobState::Done, "{:?}", job.attention);
        assert!(lab.lib.join("common/GameA Remake").is_dir());
        assert!(lab.lib.join("common/GameB/2/GameB.exe").exists());
    }

    #[test]
    fn source_changed_is_attention() {
        let lab = lab();
        let mut job = lab.job("Gladiator Who Fucks v0.9.rar");
        fs::write(
            lab.inbox("Gladiator Who Fucks v0.9.rar"),
            "veel langer dan eerst",
        )
        .unwrap();
        let out = lab.prep(&mut job, None, 1 << 40);
        assert_eq!(
            out,
            PrepareOutcome::Attention(AttentionReason::SourceChanged)
        );
    }
}
