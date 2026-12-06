//! Persistent import queue (`<lib>\.launcher\import\queue.json`).

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::import_dir;
use super::staging::{remove_staging, staging_dir, unknown_staging_dirs};
use crate::fsops::{extended, write_atomic};
use crate::i18n::tr;

const KEEP_DAYS_SECS: i64 = 30 * 24 * 3600;
const MAX_FINISHED: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobState {
    Waiting,
    Checking,
    Extracting,
    Placing,
    Done,
    Attention,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AttentionReason {
    NoSpace { needed: u64, free: u64 },
    PasswordRequired,
    WrongPassword,
    Corrupt { detail: String },
    MissingVolume { detail: String },
    NotAnArchive,
    NotAGame { detail: String, extracted: bool },
    Unclear { items: Vec<String> },
    AmbiguousGame { candidates: Vec<String> },
    SameVersion { game: String, folder: String },
    UnknownVersion { game: String, folder: String },
    CorruptManifest { game: String },
    SourceChanged,
    PlaceFailed { detail: String },
    ArchiveMoveFailed { detail: String },
    SevenZip { detail: String },
    Failed { detail: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserAction {
    Retry,
    Skip,
    AsNewGame {
        title: String,
    },
    /// `game`: folder name under `common`.
    LinkToGame {
        game: String,
    },
    Password {
        password: String,
    },
    ExtractAnyway,
    Replace,
    AsSeparateVersion,
    AsOneGame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind {
    Retry,
    Skip,
    AsNewGame,
    LinkToGame,
    Password,
    ExtractAnyway,
    Replace,
    AsSeparateVersion,
    AsOneGame,
}

impl UserAction {
    pub fn kind(&self) -> ActionKind {
        match self {
            UserAction::Retry => ActionKind::Retry,
            UserAction::Skip => ActionKind::Skip,
            UserAction::AsNewGame { .. } => ActionKind::AsNewGame,
            UserAction::LinkToGame { .. } => ActionKind::LinkToGame,
            UserAction::Password { .. } => ActionKind::Password,
            UserAction::ExtractAnyway => ActionKind::ExtractAnyway,
            UserAction::Replace => ActionKind::Replace,
            UserAction::AsSeparateVersion => ActionKind::AsSeparateVersion,
            UserAction::AsOneGame => ActionKind::AsOneGame,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartStamp {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportJob {
    pub id: String,
    /// Main volume, absolute.
    pub archive: PathBuf,
    /// All parts (main volume first).
    pub parts: Vec<PartStamp>,
    /// Dragged in from outside the inbox: the archive stays in place.
    pub external: bool,
    /// Loose dragged/chosen files (not "Import folder"): after a successful import move to
    /// `archive\`, if the setting allows it. Old queues: `false`.
    #[serde(default)]
    pub move_after: bool,
    pub total_bytes: u64,
    pub state: JobState,
    #[serde(default)]
    pub progress: Option<u8>,
    #[serde(default)]
    pub attention: Option<AttentionReason>,
    /// Never `Password` (removed before saving).
    #[serde(default)]
    pub decision: Option<UserAction>,
    /// Choice about the analysis (`AsOneGame`, `ExtractAnyway`); stays in place if a different
    /// decision later arrives in `decision`, so the same message does not appear again.
    #[serde(default)]
    pub analysis_choice: Option<UserAction>,
    #[serde(default)]
    pub staging_kept: bool,
    #[serde(default)]
    pub result: Option<ImportResult>,
    pub added_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedGame {
    pub title: String,
    pub game_folder: String,
    pub version_folder: String,
    pub new_game: bool,
    /// For an existing game: the folder of the newest local version before this import.
    #[serde(default)]
    pub previous_version: Option<String>,
    pub saves_copied: usize,
    pub saves_skipped: usize,
    pub saves_note: Option<String>,
    pub extras: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub placed: Vec<PlacedGame>,
    pub archived_to: Option<PathBuf>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queue {
    pub schema: u32,
    pub jobs: Vec<ImportJob>,
}

impl Default for Queue {
    fn default() -> Self {
        Queue {
            schema: 1,
            jobs: Vec::new(),
        }
    }
}

fn queue_path(lib: &Path) -> PathBuf {
    import_dir(lib).join("queue.json")
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn is_finished(j: &ImportJob) -> bool {
    matches!(j.state, JobState::Done | JobState::Skipped)
}

impl Queue {
    /// A missing file gives an empty queue; a broken file an `InvalidData` error
    /// (the file is left alone).
    pub fn load(lib: &Path) -> io::Result<Queue> {
        let text = match std::fs::read_to_string(queue_path(lib)) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Queue::default());
            }
            Err(e) => return Err(e),
        };
        let q: Queue = serde_json::from_str(&text).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                crate::i18n::tr("queue.unreadable", &[("error", &e.to_string())]),
            )
        })?;
        if q.schema > 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                crate::i18n::tr("queue.newer_version", &[]),
            ));
        }
        Ok(q)
    }

    pub fn save(&self, lib: &Path) -> io::Result<()> {
        std::fs::create_dir_all(extended(&import_dir(lib)))?;
        // A password never goes to disk, even if the caller forgot to remove it.
        let mut copy = self.clone();
        for j in &mut copy.jobs {
            if matches!(j.decision, Some(UserAction::Password { .. })) {
                j.decision = Some(UserAction::Retry);
            }
        }
        let json = serde_json::to_string_pretty(&copy)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        write_atomic(&queue_path(lib), &json)
    }

    /// Same main path (case-insensitive) and same size/mtime of all parts.
    pub fn knows(&self, parts: &[PartStamp]) -> bool {
        let Some(main) = parts.first() else {
            return false;
        };
        self.jobs.iter().any(|j| {
            same_path(&j.archive, &main.path)
                && j.parts.len() == parts.len()
                && j.parts.iter().zip(parts).all(|(a, b)| {
                    same_path(&a.path, &b.path) && a.size == b.size && a.mtime == b.mtime
                })
        })
    }

    pub fn enqueue(
        &mut self,
        parts: Vec<PartStamp>,
        external: bool,
        id: String,
        now: i64,
    ) -> Option<&ImportJob> {
        if parts.is_empty() || self.knows(&parts) {
            return None;
        }
        // A set that is still growing after the job was created (part 3 arrives after part 1+2): no
        // second job, but update the stamps of the unfinished job (only if it has not yet done anything
        // with the old parts).
        if let Some(j) = self
            .jobs
            .iter_mut()
            .find(|j| !is_finished(j) && same_path(&j.archive, &parts[0].path))
        {
            let refreshable = j.state == JobState::Waiting
                || (j.state == JobState::Attention
                    && matches!(
                        j.attention,
                        Some(
                            AttentionReason::MissingVolume { .. } | AttentionReason::SourceChanged
                        )
                    ));
            if refreshable {
                j.total_bytes = parts.iter().map(|p| p.size).sum();
                j.parts = parts;
                j.state = JobState::Waiting;
                j.attention = None;
                // New content: an old extraction or choice no longer applies here.
                j.staging_kept = false;
                j.decision = None;
                j.analysis_choice = None;
                j.updated_at = now;
            }
            return None;
        }
        let job = ImportJob {
            id,
            archive: parts[0].path.clone(),
            total_bytes: parts.iter().map(|p| p.size).sum(),
            parts,
            external,
            move_after: false,
            state: JobState::Waiting,
            progress: None,
            attention: None,
            decision: None,
            analysis_choice: None,
            staging_kept: false,
            result: None,
            added_at: now,
            updated_at: now,
        };
        self.jobs.push(job);
        self.jobs.last()
    }

    /// Index of the oldest waiting job.
    pub fn next_waiting(&self) -> Option<usize> {
        self.jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.state == JobState::Waiting)
            .min_by_key(|(_, j)| j.added_at)
            .map(|(i, _)| i)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ImportJob> {
        self.jobs.iter_mut().find(|j| j.id == id)
    }

    /// Applies a user action. For `Password` returns the password (for
    /// memory only; it is never kept in the queue).
    pub fn apply_action(
        &mut self,
        id: &str,
        action: UserAction,
        now: i64,
    ) -> Result<Option<String>, String> {
        let job = self
            .get_mut(id)
            .ok_or_else(|| tr("queue.unknown_import", &[]))?;
        if !allowed_actions(job).contains(&action.kind()) {
            return Err(tr("queue.action_not_allowed", &[]));
        }
        match &action {
            UserAction::AsNewGame { title } if title.trim().is_empty() => {
                return Err(tr("queue.title_required", &[]));
            }
            UserAction::LinkToGame { game } => {
                let bad = game.trim().is_empty()
                    || game.contains(['/', '\\', ':'])
                    || game.contains("..")
                    || game.chars().any(|c| (c as u32) < 0x20)
                    || game.ends_with(['.', ' ']);
                let listed = match &job.attention {
                    Some(AttentionReason::AmbiguousGame { candidates }) => {
                        candidates.contains(game)
                    }
                    _ => false,
                };
                if bad || !listed {
                    return Err(tr("queue.invalid_game_folder", &[]));
                }
            }
            _ => {}
        }
        job.updated_at = now;
        job.attention = None;
        match action {
            UserAction::Skip => {
                job.state = JobState::Skipped;
                job.staging_kept = false;
                job.decision = None;
                job.analysis_choice = None;
                Ok(None)
            }
            UserAction::Password { password } => {
                job.state = JobState::Waiting;
                job.decision.get_or_insert(UserAction::Retry);
                Ok(Some(password))
            }
            UserAction::Retry => {
                job.state = JobState::Waiting;
                job.decision.get_or_insert(UserAction::Retry);
                Ok(None)
            }
            choice @ (UserAction::AsOneGame | UserAction::ExtractAnyway) => {
                job.state = JobState::Waiting;
                job.analysis_choice = Some(choice);
                Ok(None)
            }
            other => {
                job.state = JobState::Waiting;
                job.decision = Some(other);
                Ok(None)
            }
        }
    }

    /// Cleans up old finished jobs: `Done`/`Skipped` older than 30 days and everything beyond the 200
    /// finished jobs (oldest first). Unfinished jobs always stay.
    pub fn prune(&mut self, now: i64) {
        // A skipped job whose archive is still in the inbox stays: otherwise
        // the watcher would report the archive again.
        let prunable = |j: &ImportJob| {
            is_finished(j)
                && !(j.state == JobState::Skipped
                    && std::fs::metadata(extended(&j.archive)).is_ok())
        };
        self.jobs
            .retain(|j| !(prunable(j) && now - j.updated_at > KEEP_DAYS_SECS));
        let mut finished: Vec<(i64, String)> = self
            .jobs
            .iter()
            .filter(|j| prunable(j))
            .map(|j| (j.updated_at, j.id.clone()))
            .collect();
        if finished.len() > MAX_FINISHED {
            finished.sort();
            let excess = finished.len() - MAX_FINISHED;
            let drop: Vec<String> = finished
                .into_iter()
                .take(excess)
                .map(|(_, id)| id)
                .collect();
            self.jobs
                .retain(|j| !(is_finished(j) && drop.contains(&j.id)));
        }
    }
}

/// Which actions the user may choose for this job.
pub fn allowed_actions(job: &ImportJob) -> Vec<ActionKind> {
    use ActionKind as A;
    use AttentionReason as R;
    match job.state {
        JobState::Skipped => return vec![A::Retry],
        JobState::Attention => {}
        _ => return vec![],
    }
    let Some(reason) = &job.attention else {
        return vec![A::Retry, A::Skip];
    };
    match reason {
        R::NoSpace { .. }
        | R::Corrupt { .. }
        | R::MissingVolume { .. }
        | R::SourceChanged
        | R::PlaceFailed { .. }
        | R::ArchiveMoveFailed { .. }
        | R::SevenZip { .. }
        | R::Failed { .. } => vec![A::Retry, A::Skip],
        R::PasswordRequired | R::WrongPassword => vec![A::Password, A::Skip],
        R::NotAnArchive => vec![A::Skip],
        R::NotAGame {
            extracted: false, ..
        } => vec![A::ExtractAnyway, A::AsNewGame, A::Skip],
        R::NotAGame {
            extracted: true, ..
        } => vec![A::AsNewGame, A::Skip],
        R::Unclear { .. } => vec![A::AsOneGame, A::Skip],
        R::AmbiguousGame { .. } => vec![A::LinkToGame, A::AsNewGame, A::Skip],
        R::SameVersion { .. } => vec![A::Replace, A::AsSeparateVersion, A::Skip],
        R::UnknownVersion { .. } => vec![A::AsSeparateVersion, A::Replace, A::Skip],
        R::CorruptManifest { .. } => vec![A::AsNewGame, A::Retry, A::Skip],
    }
}

/// Resets temporary states after a crash/restart. Returns warnings.
/// Deletes only the staging folders of own jobs; unknown folders are only reported.
pub fn recover_transient(lib: &Path, q: &mut Queue, now: i64) -> Vec<String> {
    let mut warnings = Vec::new();
    for j in &mut q.jobs {
        match j.state {
            JobState::Checking | JobState::Extracting => {
                j.progress = None;
                j.updated_at = now;
                match remove_staging(lib, &j.id) {
                    Ok(()) => {
                        j.state = JobState::Waiting;
                        j.staging_kept = false;
                    }
                    Err(e) => {
                        let detail =
                            tr("pipe.staging_cleanup_failed", &[("error", &e.to_string())]);
                        warnings.push(format!("{detail} ({})", j.id));
                        j.state = JobState::Attention;
                        // An interrupted extraction is never complete: never reuse.
                        j.staging_kept = false;
                        j.attention = Some(AttentionReason::Failed { detail });
                    }
                }
            }
            JobState::Attention if j.staging_kept => {
                let exists = staging_dir(lib, &j.id).is_some_and(|d| d.is_dir());
                if !exists {
                    j.staging_kept = false;
                    j.updated_at = now;
                }
            }
            _ => {}
        }
        let vanished = j.state == JobState::Waiting
            && matches!(
                std::fs::metadata(extended(&j.archive)),
                Err(e) if e.kind() == io::ErrorKind::NotFound
            );
        if vanished {
            j.state = JobState::Skipped;
            j.attention = None;
            j.updated_at = now;
            warnings.push(tr(
                "queue.archive_gone",
                &[("path", &j.archive.display().to_string())],
            ));
        }
    }
    for d in unknown_staging_dirs(lib, q) {
        warnings.push(tr(
            "queue.unknown_staging",
            &[("path", &d.display().to_string())],
        ));
    }
    warnings
}

#[cfg(test)]
pub(crate) fn test_job(id: &str, state: JobState) -> ImportJob {
    ImportJob {
        id: id.into(),
        archive: PathBuf::from("C:\\nope\\x.zip"),
        parts: vec![],
        external: false,
        move_after: false,
        total_bytes: 0,
        state,
        progress: None,
        attention: None,
        decision: None,
        analysis_choice: None,
        staging_kept: false,
        result: None,
        added_at: 0,
        updated_at: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ID: &str = "20261130-142501-7f3a";

    fn stamp(p: &str, size: u64) -> PartStamp {
        PartStamp {
            path: PathBuf::from(p),
            size,
            mtime: 5,
        }
    }

    fn attn(r: AttentionReason) -> ImportJob {
        let mut j = test_job(ID, JobState::Attention);
        j.attention = Some(r);
        j
    }

    #[test]
    fn old_queue_without_move_after_loads() {
        let mut j =
            serde_json::to_value(test_job("20261201-120000-0001", JobState::Waiting)).unwrap();
        j.as_object_mut().unwrap().remove("moveAfter");
        let job: ImportJob = serde_json::from_value(j).unwrap();
        assert!(!job.move_after);
    }

    #[test]
    fn round_trip_and_camel_case() {
        let t = tempfile::tempdir().unwrap();
        let mut j = attn(AttentionReason::SameVersion {
            game: "G".into(),
            folder: "v1".into(),
        });
        j.decision = Some(UserAction::AsSeparateVersion);
        j.staging_kept = true;
        let q = Queue {
            schema: 1,
            jobs: vec![j],
        };
        q.save(t.path()).unwrap();
        assert_eq!(Queue::load(t.path()).unwrap(), q);
        let raw = fs::read_to_string(queue_path(t.path())).unwrap();
        assert!(raw.contains("\"state\": \"attention\""), "{raw}");
        assert!(raw.contains("\"type\": \"sameVersion\""), "{raw}");
        assert!(raw.contains("\"stagingKept\""), "{raw}");
        assert_eq!(Queue::load(&t.path().join("leeg")).unwrap().jobs.len(), 0);
    }

    #[test]
    fn corrupt_queue_not_overwritten() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(import_dir(t.path())).unwrap();
        let p = queue_path(t.path());
        fs::write(&p, "{kapot").unwrap();
        let e = Queue::load(t.path()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&p).unwrap(), b"{kapot");
    }

    #[test]
    fn enqueue_dedup() {
        let mut q = Queue::default();
        let parts = vec![stamp("C:\\inbox\\A.zip", 10)];
        assert!(q.enqueue(parts.clone(), false, ID.into(), 1).is_some());
        assert!(
            q.enqueue(parts, false, "20261130-142501-7f3b".into(), 2)
                .is_none()
        );
        let other = vec![stamp("C:\\INBOX\\a.zip", 11)];
        // Same main path, different stamp, job still waiting: update stamps, no second job.
        assert!(
            q.enqueue(other, false, "20261130-142501-7f3c".into(), 3)
                .is_none()
        );
        assert_eq!(q.jobs.len(), 1);
        assert_eq!(q.jobs[0].total_bytes, 11);
        let same_ci = vec![stamp("c:\\inbox\\a.ZIP", 11)];
        assert!(q.knows(&same_ci));
    }

    #[test]
    fn analysis_choice_is_kept_apart_from_decision() {
        let mut q = Queue::default();
        let mut j = attn(AttentionReason::Unclear { items: vec![] });
        j.state = JobState::Attention;
        q.jobs.push(j);
        q.apply_action(ID, UserAction::AsOneGame, 1).unwrap();
        assert_eq!(q.jobs[0].analysis_choice, Some(UserAction::AsOneGame));
        assert!(q.jobs[0].decision.is_none());
        q.jobs[0].state = JobState::Attention;
        q.jobs[0].attention = Some(AttentionReason::SameVersion {
            game: "G".into(),
            folder: "v".into(),
        });
        q.apply_action(ID, UserAction::Replace, 2).unwrap();
        assert_eq!(q.jobs[0].analysis_choice, Some(UserAction::AsOneGame));
        assert_eq!(q.jobs[0].decision, Some(UserAction::Replace));
        // Retry/Password do not overwrite an existing decision.
        q.jobs[0].state = JobState::Attention;
        q.jobs[0].attention = Some(AttentionReason::SourceChanged);
        q.apply_action(ID, UserAction::Retry, 3).unwrap();
        assert_eq!(q.jobs[0].decision, Some(UserAction::Replace));
        // Skip clears everything.
        q.jobs[0].state = JobState::Attention;
        q.jobs[0].attention = Some(AttentionReason::SourceChanged);
        q.apply_action(ID, UserAction::Skip, 4).unwrap();
        assert!(q.jobs[0].analysis_choice.is_none() && q.jobs[0].decision.is_none());
    }

    #[test]
    fn growing_set_updates_unfinished_job() {
        let mut q = Queue::default();
        let p12 = vec![
            stamp("C:\\inbox\\B.part1.rar", 10),
            stamp("C:\\inbox\\B.part2.rar", 10),
        ];
        assert!(q.enqueue(p12, false, ID.into(), 1).is_some());
        q.jobs[0].state = JobState::Attention;
        q.jobs[0].attention = Some(AttentionReason::MissingVolume { detail: "3".into() });
        q.jobs[0].staging_kept = true;
        q.jobs[0].decision = Some(UserAction::Replace);
        q.jobs[0].analysis_choice = Some(UserAction::AsOneGame);
        let mut p123 = vec![
            stamp("C:\\inbox\\B.part1.rar", 10),
            stamp("C:\\inbox\\B.part2.rar", 10),
            stamp("C:\\inbox\\B.part3.rar", 5),
        ];
        assert!(
            q.enqueue(p123.clone(), false, "20261130-142501-7f3b".into(), 9)
                .is_none()
        );
        assert_eq!(q.jobs.len(), 1);
        assert_eq!(q.jobs[0].parts.len(), 3);
        assert_eq!(q.jobs[0].total_bytes, 25);
        assert_eq!(q.jobs[0].state, JobState::Waiting);
        assert!(q.jobs[0].attention.is_none());
        assert!(!q.jobs[0].staging_kept);
        assert!(q.jobs[0].decision.is_none() && q.jobs[0].analysis_choice.is_none());
        // A job that is already busy is not touched and gets no sibling either.
        q.jobs[0].state = JobState::Extracting;
        p123[2].size = 6;
        assert!(
            q.enqueue(p123.clone(), false, "20261130-142501-7f3c".into(), 10)
                .is_none()
        );
        assert_eq!(q.jobs.len(), 1);
        assert_eq!(q.jobs[0].parts[2].size, 5);
        // Finished job: a new download is a new job.
        q.jobs[0].state = JobState::Done;
        assert!(
            q.enqueue(p123, false, "20261130-142501-7f3d".into(), 11)
                .is_some()
        );
    }

    #[test]
    fn allowed_actions_table() {
        use ActionKind as A;
        use AttentionReason as R;
        let s = |x: &str| x.to_string();
        let cases: Vec<(R, Vec<A>)> = vec![
            (R::NoSpace { needed: 1, free: 0 }, vec![A::Retry, A::Skip]),
            (R::Corrupt { detail: s("") }, vec![A::Retry, A::Skip]),
            (R::MissingVolume { detail: s("") }, vec![A::Retry, A::Skip]),
            (R::SourceChanged, vec![A::Retry, A::Skip]),
            (R::PlaceFailed { detail: s("") }, vec![A::Retry, A::Skip]),
            (
                R::ArchiveMoveFailed { detail: s("") },
                vec![A::Retry, A::Skip],
            ),
            (R::SevenZip { detail: s("") }, vec![A::Retry, A::Skip]),
            (R::Failed { detail: s("") }, vec![A::Retry, A::Skip]),
            (R::PasswordRequired, vec![A::Password, A::Skip]),
            (R::WrongPassword, vec![A::Password, A::Skip]),
            (R::NotAnArchive, vec![A::Skip]),
            (
                R::NotAGame {
                    detail: s(""),
                    extracted: false,
                },
                vec![A::ExtractAnyway, A::AsNewGame, A::Skip],
            ),
            (
                R::NotAGame {
                    detail: s(""),
                    extracted: true,
                },
                vec![A::AsNewGame, A::Skip],
            ),
            (R::Unclear { items: vec![] }, vec![A::AsOneGame, A::Skip]),
            (
                R::AmbiguousGame { candidates: vec![] },
                vec![A::LinkToGame, A::AsNewGame, A::Skip],
            ),
            (
                R::SameVersion {
                    game: s(""),
                    folder: s(""),
                },
                vec![A::Replace, A::AsSeparateVersion, A::Skip],
            ),
            (
                R::UnknownVersion {
                    game: s(""),
                    folder: s(""),
                },
                vec![A::AsSeparateVersion, A::Replace, A::Skip],
            ),
            (
                R::CorruptManifest { game: s("") },
                vec![A::AsNewGame, A::Retry, A::Skip],
            ),
        ];
        for (r, want) in cases {
            assert_eq!(allowed_actions(&attn(r.clone())), want, "{r:?}");
        }
        assert_eq!(
            allowed_actions(&test_job(ID, JobState::Skipped)),
            vec![A::Retry]
        );
        assert!(allowed_actions(&test_job(ID, JobState::Waiting)).is_empty());
    }

    #[test]
    fn password_never_persisted() {
        let t = tempfile::tempdir().unwrap();
        let mut q = Queue {
            schema: 1,
            jobs: vec![attn(AttentionReason::PasswordRequired)],
        };
        let pw = q
            .apply_action(
                ID,
                UserAction::Password {
                    password: "geheim".into(),
                },
                9,
            )
            .unwrap();
        assert_eq!(pw.as_deref(), Some("geheim"));
        assert_eq!(q.jobs[0].decision, Some(UserAction::Retry));
        assert_eq!(q.jobs[0].state, JobState::Waiting);
        q.save(t.path()).unwrap();
        let raw = fs::read_to_string(queue_path(t.path())).unwrap();
        assert!(!raw.contains("geheim"));
    }

    #[test]
    fn invalid_action_refused() {
        let mut q = Queue {
            schema: 1,
            jobs: vec![attn(AttentionReason::NoSpace { needed: 1, free: 0 })],
        };
        assert!(q.apply_action(ID, UserAction::Replace, 1).is_err());
        assert_eq!(q.jobs[0].state, JobState::Attention);
        q.jobs[0].attention = Some(AttentionReason::AmbiguousGame {
            candidates: vec![
                "Goed".into(),
                "C:x".into(),
                "punt.".into(),
                "a\u{1}b".into(),
            ],
        });
        for bad in ["C:x", "punt.", "a\u{1}b", "Onbekend", "Goed ", ""] {
            assert!(
                q.apply_action(ID, UserAction::LinkToGame { game: bad.into() }, 1)
                    .is_err(),
                "{bad:?}"
            );
        }
        assert_eq!(q.jobs[0].state, JobState::Attention);
        assert!(
            q.apply_action(
                ID,
                UserAction::LinkToGame {
                    game: "..\\x".into()
                },
                1
            )
            .is_err()
        );
        assert!(
            q.apply_action(ID, UserAction::AsNewGame { title: "  ".into() }, 1)
                .is_err()
        );
        assert!(
            q.apply_action(
                ID,
                UserAction::LinkToGame {
                    game: "Goed".into()
                },
                1
            )
            .is_ok()
        );
        assert_eq!(
            q.jobs[0].decision,
            Some(UserAction::LinkToGame {
                game: "Goed".into()
            })
        );
        // Skip
        q.jobs[0].state = JobState::Attention;
        q.jobs[0].attention = Some(AttentionReason::NotAnArchive);
        q.jobs[0].staging_kept = true;
        q.apply_action(ID, UserAction::Skip, 2).unwrap();
        assert_eq!(q.jobs[0].state, JobState::Skipped);
        assert!(!q.jobs[0].staging_kept && q.jobs[0].attention.is_none());
    }

    #[test]
    fn recover_resets_transient_jobs() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path();
        let arch = lib.join("x.zip");
        fs::write(&arch, "z").unwrap();
        let ids = [
            "20261130-000000-0001",
            "20261130-000000-0002",
            "20261130-000000-0003",
            "20261130-000000-0004",
        ];
        for id in &ids[..3] {
            fs::create_dir_all(lib.join("staging").join(id).join("sub")).unwrap();
        }
        let mut jobs: Vec<ImportJob> = ids
            .iter()
            .zip([
                JobState::Checking,
                JobState::Extracting,
                JobState::Placing,
                JobState::Attention,
            ])
            .map(|(id, s)| {
                let mut j = test_job(id, s);
                j.archive = arch.clone();
                j
            })
            .collect();
        jobs[0].progress = Some(40);
        jobs[3].staging_kept = true;
        jobs[3].attention = Some(AttentionReason::NotAnArchive);
        let mut q = Queue { schema: 1, jobs };
        let w = recover_transient(lib, &mut q, 50);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(q.jobs[0].state, JobState::Waiting);
        assert_eq!(q.jobs[0].progress, None);
        assert_eq!(q.jobs[1].state, JobState::Waiting);
        assert!(!lib.join("staging").join(ids[0]).exists());
        assert!(!lib.join("staging").join(ids[1]).exists());
        assert_eq!(q.jobs[2].state, JobState::Placing);
        assert!(lib.join("staging").join(ids[2]).exists());
        assert_eq!(q.jobs[3].state, JobState::Attention);
        assert!(!q.jobs[3].staging_kept);
    }

    #[test]
    fn prune_keeps_skipped_with_archive_present() {
        let t = tempfile::tempdir().unwrap();
        let now = 100 * 24 * 3600;
        let here = t.path().join("hier.zip");
        fs::write(&here, "z").unwrap();
        let mut a = test_job("20261130-000000-0001", JobState::Skipped);
        a.archive = here;
        let mut b = test_job("20261130-000000-0002", JobState::Skipped);
        b.archive = t.path().join("weg.zip");
        let mut q = Queue {
            schema: 1,
            jobs: vec![a, b],
        };
        q.prune(now);
        assert_eq!(q.jobs.len(), 1);
        assert_eq!(q.jobs[0].id, "20261130-000000-0001");
    }

    #[test]
    fn schema_and_default() {
        assert_eq!(Queue::default().schema, 1);
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(import_dir(t.path())).unwrap();
        fs::write(queue_path(t.path()), "{\"schema\":2,\"jobs\":[]}").unwrap();
        assert_eq!(
            Queue::load(t.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn save_strips_password_decision() {
        let t = tempfile::tempdir().unwrap();
        let mut j = test_job(ID, JobState::Waiting);
        j.decision = Some(UserAction::Password {
            password: "geheim".into(),
        });
        Queue {
            schema: 1,
            jobs: vec![j],
        }
        .save(t.path())
        .unwrap();
        let raw = fs::read_to_string(queue_path(t.path())).unwrap();
        assert!(!raw.contains("geheim"));
        assert_eq!(
            Queue::load(t.path()).unwrap().jobs[0].decision,
            Some(UserAction::Retry)
        );
    }

    #[test]
    fn failed_staging_removal_goes_to_attention() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        fs::create_dir_all(&lib).unwrap();
        let target = t.path().join("elders");
        fs::create_dir_all(target.join(ID)).unwrap();
        let ok = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(lib.join("staging"))
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let arch = lib.join("x.zip");
        fs::write(&arch, "z").unwrap();
        let mut j = test_job(ID, JobState::Extracting);
        j.archive = arch;
        let mut q = Queue {
            schema: 1,
            jobs: vec![j],
        };
        recover_transient(&lib, &mut q, 5);
        assert_eq!(q.jobs[0].state, JobState::Attention);
        assert!(matches!(
            q.jobs[0].attention,
            Some(AttentionReason::Failed { .. })
        ));
        assert!(target.join(ID).exists());
        // A half-extracted folder that cannot be removed is never reused as complete.
        assert!(!q.jobs[0].staging_kept);
    }

    #[test]
    fn vanished_archive_skipped() {
        let t = tempfile::tempdir().unwrap();
        let mut j = test_job(ID, JobState::Waiting);
        j.archive = t.path().join("weg.zip");
        let mut q = Queue {
            schema: 1,
            jobs: vec![j],
        };
        let w = recover_transient(t.path(), &mut q, 5);
        assert_eq!(q.jobs[0].state, JobState::Skipped);
        assert!(w.iter().any(|m| m.contains("Archief verdwenen uit inbox")));
    }

    #[test]
    fn prune_keeps_recent() {
        let now = 100 * 24 * 3600;
        let mut q = Queue::default();
        for i in 0..205 {
            let mut j = test_job(&format!("20261130-000000-{i:04x}"), JobState::Done);
            j.updated_at = now - 1000 + i;
            q.jobs.push(j);
        }
        let mut old = test_job("20261130-000000-aaaa", JobState::Done);
        old.updated_at = now - 31 * 24 * 3600;
        q.jobs.push(old);
        let mut w = test_job("20261130-000000-bbbb", JobState::Waiting);
        w.updated_at = 0;
        q.jobs.push(w);
        q.prune(now);
        let done = q.jobs.iter().filter(|j| j.state == JobState::Done).count();
        assert_eq!(done, 200);
        assert!(q.jobs.iter().any(|j| j.id == "20261130-000000-bbbb"));
        assert!(!q.jobs.iter().any(|j| j.id == "20261130-000000-aaaa"));
        // oldest finished ones were discarded
        assert!(!q.jobs.iter().any(|j| j.id == "20261130-000000-0000"));
    }
}
