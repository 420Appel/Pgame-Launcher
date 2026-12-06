//! Append-only move journal (JSON Lines): `Intent` is written out before every action.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::fsops::extended;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Action {
    MkDir { path: PathBuf },
    Move { from: PathBuf, to: PathBuf },
    WriteManifest { path: PathBuf, json: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rec", rename_all = "camelCase")]
pub enum Record {
    Begin {
        run_id: String,
        source: PathBuf,
        target: PathBuf,
        started_at: i64,
        total: usize,
    },
    Intent {
        seq: usize,
        action: Action,
        #[serde(default)]
        previous: Option<String>,
    },
    Done {
        seq: usize,
        #[serde(default)]
        noop: bool,
    },
    Failed {
        seq: usize,
        error: String,
    },
    End {
        finished_at: i64,
    },
    UndoIntent {
        seq: usize,
    },
    Undone {
        seq: usize,
    },
    UndoFailed {
        seq: usize,
        error: String,
    },
    UndoEnd {
        finished_at: i64,
    },
    /// Marked as closed without restoring anything (run without a readable manifest); no file
    /// changes.
    Abandoned {
        at: i64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum EntryState {
    Pending,
    Done { noop: bool },
    Failed(String),
    UndoPending,
    Undone,
    UndoFailed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunEntry {
    pub seq: usize,
    pub action: Action,
    pub previous: Option<String>,
    pub state: EntryState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RunStatus {
    Complete,
    Incomplete,
    Undone,
    UndoIncomplete,
    /// Run was explicitly closed without recovery (`Record::Abandoned`).
    Abandoned,
    /// Undo started and finished without open steps, but with at least one failed step
    /// (`UndoFailed`); does not block undoing older runs.
    UndoneWithErrors,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunState {
    pub run_id: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub started_at: i64,
    pub total: usize,
    pub entries: Vec<RunEntry>,
    pub ended: bool,
    pub undo_started: bool,
    pub undo_ended: bool,
    /// `Record::Abandoned` seen.
    pub abandoned: bool,
    /// Seqs of Done/Failed/Undo* records without a matching Intent.
    pub orphan_records: Vec<usize>,
    /// Seqs with a second, deviating or too-late `Intent` (the first is kept).
    pub conflicting_intents: Vec<usize>,
    /// Number of damaged (unparseable, non-truncated) lines in the journal.
    pub corrupt_lines: usize,
    /// The journal could not be read or has no valid `Begin`.
    pub unreadable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub started_at: i64,
    pub status: RunStatus,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    /// Journal is damaged/unreadable or contains records without Intent; never show as safely
    /// complete.
    pub corrupt: bool,
    pub corrupt_lines: usize,
    pub orphan_records: usize,
    pub conflicting_intents: usize,
    /// Merge run ("Add folder"): `move`, `copy` or `unknown`; `None` for regular runs.
    pub merge: Option<String>,
}

pub struct Journal {
    path: PathBuf,
    file: File,
}

impl Journal {
    /// Creates a new journal; an existing file with the same run id is an error.
    pub fn create(journal_dir: &Path, run_id: &str) -> io::Result<Journal> {
        fs::create_dir_all(extended(journal_dir))?;
        let path = journal_dir.join(format!("{run_id}.jsonl"));
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(extended(&path))?;
        Ok(Journal { path, file })
    }

    /// Opens an existing journal to append to. If the file ends in the middle of a line (crash),
    /// that line is first closed with a newline so new records do not stick to the rest.
    pub fn open_append(path: &Path) -> io::Result<Journal> {
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .open(extended(path))?;
        let len = file.metadata()?.len();
        if len > 0 {
            file.seek(SeekFrom::Start(len - 1))?;
            let mut last = [0u8; 1];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
                file.sync_data()?;
            }
        }
        Ok(Journal {
            path: path.to_path_buf(),
            file,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One line of JSON + `\n` in one write, then `sync_data`.
    pub fn append(&mut self, rec: &Record) -> io::Result<()> {
        self.append_value(rec)
    }

    /// Like `append`, for arbitrary records (own jsonl formats): one line + `\n` + `sync_data`.
    pub fn append_value<T: Serialize>(&mut self, v: &T) -> io::Result<()> {
        let mut line = serde_json::to_string(v).map_err(io::Error::other)?;
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.sync_data()
    }
}

pub fn journal_dir(target: &Path) -> PathBuf {
    target.join(".launcher").join("journal")
}

/// Reads all records. A last line without `\n` (truncated write) and truncated (EOF) lines from a
/// previously recovered crash are harmless and are skipped; other unparseable lines are skipped too
/// (use `read_records_checked` to count them).
pub fn read_records(path: &Path) -> io::Result<Vec<Record>> {
    read_records_checked(path).map(|(r, _)| r)
}

/// Like `read_records`, plus the number of truly damaged lines (syntax error or unknown content).
pub fn read_records_checked(path: &Path) -> io::Result<(Vec<Record>, usize)> {
    read_jsonl(path)
}

/// Generic variant of `read_records_checked` for any jsonl format (same tolerance).
pub fn read_jsonl<T: DeserializeOwned>(path: &Path) -> io::Result<(Vec<T>, usize)> {
    let bytes = fs::read(extended(path))?;
    let text = String::from_utf8_lossy(&bytes);
    let complete = match text.rfind('\n') {
        Some(i) => &text[..i],
        None => return Ok((Vec::new(), 0)),
    };
    let (mut recs, mut corrupt) = (Vec::new(), 0);
    for line in complete.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<T>(line) {
            Ok(r) => recs.push(r),
            // Truncated line (crash while writing, later closed by open_append): harmless.
            Err(e) if e.classify() == serde_json::error::Category::Eof => {}
            Err(_) => corrupt += 1,
        }
    }
    Ok((recs, corrupt))
}

/// Reads and replays one journal, including the number of damaged lines.
pub fn load_run(path: &Path) -> io::Result<RunState> {
    let (recs, corrupt) = read_records_checked(path)?;
    let mut st = replay(&recs)?;
    st.corrupt_lines = corrupt;
    Ok(st)
}

pub fn replay(records: &[Record]) -> io::Result<RunState> {
    let mut state: Option<RunState> = None;
    for rec in records {
        if let Record::Begin {
            run_id,
            source,
            target,
            started_at,
            total,
        } = rec
        {
            if state.is_none() {
                state = Some(RunState {
                    run_id: run_id.clone(),
                    source: source.clone(),
                    target: target.clone(),
                    started_at: *started_at,
                    total: *total,
                    entries: Vec::new(),
                    ended: false,
                    undo_started: false,
                    undo_ended: false,
                    ..Default::default()
                });
            }
            continue;
        }
        let Some(s) = state.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                crate::i18n::tr("journal.no_begin", &[]),
            ));
        };
        let set = |s: &mut RunState, seq: usize, st: EntryState| {
            if let Some(e) = s.entries.iter_mut().rev().find(|e| e.seq == seq) {
                e.state = st;
            } else {
                s.orphan_records.push(seq);
            }
        };
        match rec {
            Record::Begin { .. } => {}
            Record::Intent {
                seq,
                action,
                previous,
            } => {
                match s.entries.iter_mut().find(|e| e.seq == *seq) {
                    // Duplicate Intent: the FIRST action and `previous` are kept (undo needs the
                    // original content). Only an identical repeat of a still-open action is
                    // harmless; everything else is marked.
                    Some(existing) => {
                        if existing.action == *action && existing.state == EntryState::Pending {
                            // Repeated attempt after a crash: stays Pending.
                        } else {
                            s.conflicting_intents.push(*seq);
                        }
                    }
                    None => s.entries.push(RunEntry {
                        seq: *seq,
                        action: action.clone(),
                        previous: previous.clone(),
                        state: EntryState::Pending,
                    }),
                }
            }
            Record::Done { seq, noop } => set(s, *seq, EntryState::Done { noop: *noop }),
            Record::Failed { seq, error } => set(s, *seq, EntryState::Failed(error.clone())),
            Record::End { .. } => s.ended = true,
            Record::UndoIntent { seq } => {
                s.undo_started = true;
                set(s, *seq, EntryState::UndoPending);
            }
            Record::Undone { seq } => set(s, *seq, EntryState::Undone),
            Record::UndoFailed { seq, error } => {
                set(s, *seq, EntryState::UndoFailed(error.clone()))
            }
            Record::UndoEnd { .. } => s.undo_ended = true,
            Record::Abandoned { .. } => s.abandoned = true,
        }
    }
    state.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            crate::i18n::tr("journal.no_begin_at_all", &[]),
        )
    })
}

impl RunState {
    pub fn status(&self) -> RunStatus {
        if self.abandoned {
            RunStatus::Abandoned
        } else if self.undo_ended {
            RunStatus::Undone
        } else if self.undo_started {
            let open = self
                .entries
                .iter()
                .any(|e| matches!(e.state, EntryState::Pending | EntryState::UndoPending));
            let failed = self
                .entries
                .iter()
                .any(|e| matches!(e.state, EntryState::UndoFailed(_)));
            if !open && failed {
                RunStatus::UndoneWithErrors
            } else {
                RunStatus::UndoIncomplete
            }
        } else if self.ended
            && !self.unreadable
            && self.corrupt_lines == 0
            && self.orphan_records.is_empty()
            && self.conflicting_intents.is_empty()
        {
            RunStatus::Complete
        } else {
            RunStatus::Incomplete
        }
    }

    pub fn summary(&self) -> RunSummary {
        let count =
            |f: fn(&EntryState) -> bool| self.entries.iter().filter(|e| f(&e.state)).count();
        RunSummary {
            run_id: self.run_id.clone(),
            source: self.source.clone(),
            target: self.target.clone(),
            started_at: self.started_at,
            status: self.status(),
            total: self.total,
            done: count(|s| matches!(s, EntryState::Done { .. })),
            failed: count(|s| matches!(s, EntryState::Failed(_))),
            corrupt: self.unreadable
                || self.corrupt_lines > 0
                || !self.orphan_records.is_empty()
                || !self.conflicting_intents.is_empty(),
            conflicting_intents: self.conflicting_intents.len(),
            corrupt_lines: self.corrupt_lines,
            orphan_records: self.orphan_records.len(),
            merge: None,
        }
    }
}

/// All runs in the journal folder (only `*.jsonl`), newest first. Missing folder → empty.
/// Unreadable journals or journals without a valid `Begin` appear as `RunState` with `unreadable:
/// true` (status `Incomplete`) instead of disappearing.
pub fn list_runs(journal_dir: &Path) -> io::Result<Vec<RunState>> {
    let rd = match fs::read_dir(extended(journal_dir)) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(files
        .iter()
        .map(|p| {
            load_run(p).unwrap_or_else(|_| RunState {
                run_id: p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                unreadable: true,
                ..Default::default()
            })
        })
        .collect())
}

pub fn new_run_id(now: chrono::DateTime<chrono::Local>) -> String {
    let n = now.timestamp_subsec_nanos();
    format!(
        "{}-{:04x}",
        now.format("%Y%m%d-%H%M%S"),
        (n ^ (n >> 16)) & 0xffff
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::io::Write;

    fn begin(total: usize) -> Record {
        Record::Begin {
            run_id: "r".into(),
            source: PathBuf::from(r"C:\src"),
            target: PathBuf::from(r"C:\dst"),
            started_at: 1,
            total,
        }
    }
    fn mv(seq: usize) -> Record {
        Record::Intent {
            seq,
            action: Action::Move {
                from: PathBuf::from("a"),
                to: PathBuf::from("b"),
            },
            previous: None,
        }
    }

    #[test]
    fn round_trip() {
        let t = tempfile::tempdir().unwrap();
        let mut j = Journal::create(t.path(), "r1").unwrap();
        let recs = vec![
            begin(1),
            mv(0),
            Record::Done {
                seq: 0,
                noop: false,
            },
            Record::End { finished_at: 2 },
        ];
        for r in &recs {
            j.append(r).unwrap();
        }
        assert_eq!(read_records(j.path()).unwrap(), recs);
    }

    #[test]
    fn truncated_last_line_ignored() {
        let t = tempfile::tempdir().unwrap();
        let mut j = Journal::create(t.path(), "r1").unwrap();
        for r in [
            begin(1),
            mv(0),
            Record::Done {
                seq: 0,
                noop: false,
            },
        ] {
            j.append(&r).unwrap();
        }
        let path = j.path().to_path_buf();
        drop(j);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(br#"{"rec":"done","se"#).unwrap();
        drop(f);
        assert_eq!(read_records(&path).unwrap().len(), 3);
        // Appending after a crash must not stick the truncated line to a new record.
        let mut j = Journal::open_append(&path).unwrap();
        j.append(&Record::End { finished_at: 5 }).unwrap();
        let recs = read_records(&path).unwrap();
        assert_eq!(recs.len(), 4);
        assert_eq!(recs[3], Record::End { finished_at: 5 });
    }

    #[test]
    fn replay_states() {
        let mut recs = vec![
            begin(3),
            mv(0),
            Record::Done {
                seq: 0,
                noop: false,
            },
            mv(1),
            Record::Failed {
                seq: 1,
                error: "x".into(),
            },
            mv(2),
        ];
        let s = replay(&recs).unwrap();
        let states: Vec<_> = s.entries.iter().map(|e| e.state.clone()).collect();
        assert_eq!(
            states,
            vec![
                EntryState::Done { noop: false },
                EntryState::Failed("x".into()),
                EntryState::Pending
            ]
        );
        assert_eq!(s.status(), RunStatus::Incomplete);
        recs.push(Record::End { finished_at: 9 });
        assert_eq!(replay(&recs).unwrap().status(), RunStatus::Complete);
        recs.push(Record::UndoIntent { seq: 0 });
        let s = replay(&recs).unwrap();
        assert_eq!(s.status(), RunStatus::UndoIncomplete);
        assert_eq!(s.entries[0].state, EntryState::UndoPending);
        recs.push(Record::Undone { seq: 0 });
        recs.push(Record::UndoEnd { finished_at: 10 });
        let s = replay(&recs).unwrap();
        assert_eq!(s.status(), RunStatus::Undone);
        assert_eq!(s.entries[0].state, EntryState::Undone);
        let sum = s.summary();
        assert_eq!((sum.total, sum.done, sum.failed), (3, 0, 1));
    }

    #[test]
    fn corrupt_lines_are_reported() {
        let t = tempfile::tempdir().unwrap();
        let mut j = Journal::create(t.path(), "r1").unwrap();
        j.append(&begin(1)).unwrap();
        j.append(&mv(0)).unwrap();
        let path = j.path().to_path_buf();
        drop(j);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"dit is geen json\n").unwrap();
        drop(f);
        let mut j = Journal::open_append(&path).unwrap();
        j.append(&Record::Done {
            seq: 0,
            noop: false,
        })
        .unwrap();
        j.append(&Record::End { finished_at: 3 }).unwrap();
        let (recs, corrupt) = read_records_checked(&path).unwrap();
        assert_eq!((recs.len(), corrupt), (4, 1));
        let st = load_run(&path).unwrap();
        assert_eq!(st.corrupt_lines, 1);
        assert_eq!(st.status(), RunStatus::Incomplete);
        let sum = st.summary();
        assert!(sum.corrupt);
        assert_eq!(sum.corrupt_lines, 1);
    }

    #[test]
    fn repaired_truncated_tail_is_benign() {
        let t = tempfile::tempdir().unwrap();
        let mut j = Journal::create(t.path(), "r1").unwrap();
        j.append(&begin(0)).unwrap();
        let path = j.path().to_path_buf();
        drop(j);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(br#"{"rec":"done","se"#).unwrap();
        drop(f);
        let mut j = Journal::open_append(&path).unwrap();
        j.append(&Record::End { finished_at: 3 }).unwrap();
        let st = load_run(&path).unwrap();
        assert_eq!(st.corrupt_lines, 0);
        assert_eq!(st.status(), RunStatus::Complete);
        assert!(!st.summary().corrupt);
    }

    #[test]
    fn orphan_records_flagged() {
        let recs = vec![
            begin(1),
            Record::Done {
                seq: 7,
                noop: false,
            },
            Record::Failed {
                seq: 8,
                error: "x".into(),
            },
            Record::UndoIntent { seq: 9 },
        ];
        let st = replay(&recs).unwrap();
        assert_eq!(st.orphan_records, vec![7, 8, 9]);
        let mut with_end = recs[..3].to_vec();
        with_end.push(Record::End { finished_at: 1 });
        let st = replay(&with_end).unwrap();
        assert_eq!(st.orphan_records, vec![7, 8]);
        assert_eq!(st.status(), RunStatus::Incomplete);
        assert!(st.summary().corrupt);
        assert_eq!(st.summary().orphan_records, 2);
    }

    #[test]
    fn duplicate_intent_keeps_first_previous() {
        let wm = |prev: &str| Record::Intent {
            seq: 0,
            action: Action::WriteManifest {
                path: PathBuf::from("game.json"),
                json: "{}".into(),
            },
            previous: Some(prev.into()),
        };
        // Crash after Intent (before Done), then the same action again with a different `previous`.
        let st = replay(&[begin(1), wm("origineel"), wm("al-overschreven")]).unwrap();
        assert_eq!(st.entries.len(), 1);
        assert_eq!(st.entries[0].previous.as_deref(), Some("origineel"));
        assert_eq!(st.entries[0].state, EntryState::Pending);
        assert!(st.conflicting_intents.is_empty());
    }

    #[test]
    fn conflicting_duplicate_intent_flagged() {
        let dir = Record::Intent {
            seq: 0,
            action: Action::MkDir {
                path: PathBuf::from("d"),
            },
            previous: Some("p".into()),
        };
        // Different action for the same seq.
        let st = replay(&[begin(1), mv(0), dir.clone()]).unwrap();
        assert_eq!(st.conflicting_intents, vec![0]);
        assert!(matches!(st.entries[0].action, Action::Move { .. }));
        assert_eq!(st.entries[0].previous, None);
        let mut recs = vec![begin(1), mv(0), dir, Record::End { finished_at: 1 }];
        assert_eq!(replay(&recs).unwrap().status(), RunStatus::Incomplete);
        assert!(replay(&recs).unwrap().summary().corrupt);
        // Same action, but the first is already Done: also marked, state stays Done.
        recs = vec![
            begin(1),
            mv(0),
            Record::Done {
                seq: 0,
                noop: false,
            },
            mv(0),
        ];
        let st = replay(&recs).unwrap();
        assert_eq!(st.conflicting_intents, vec![0]);
        assert_eq!(st.entries[0].state, EntryState::Done { noop: false });
        assert_eq!(st.summary().conflicting_intents, 1);
    }

    #[test]
    fn list_runs_surfaces_unreadable_journals() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("journal");
        let mut j = Journal::create(&dir, "20261130-100000-aaaa").unwrap();
        j.append(&begin(0)).unwrap();
        std::fs::write(
            dir.join("20261130-120000-bbbb.jsonl"),
            "rommel\nmeer rommel\n",
        )
        .unwrap();
        let runs = list_runs(&dir).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].run_id, "20261130-120000-bbbb");
        assert!(runs[0].unreadable);
        let sum = runs[0].summary();
        assert!(sum.corrupt);
        assert_eq!(sum.status, RunStatus::Incomplete);
        assert!(!runs[1].summary().corrupt);
    }

    #[test]
    fn replay_requires_begin() {
        let e = replay(&[mv(0)]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn create_refuses_existing() {
        let t = tempfile::tempdir().unwrap();
        Journal::create(t.path(), "r1").unwrap();
        assert!(Journal::create(t.path(), "r1").is_err());
    }

    #[test]
    fn list_runs_newest_first() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("journal");
        for id in ["20261130-100000-aaaa", "20261130-120000-bbbb"] {
            let mut j = Journal::create(&dir, id).unwrap();
            j.append(&Record::Begin {
                run_id: id.into(),
                source: PathBuf::from("s"),
                target: PathBuf::from("t"),
                started_at: 1,
                total: 0,
            })
            .unwrap();
        }
        std::fs::write(dir.join("20261130-120000-bbbb.plan.json"), "{}").unwrap();
        let runs = list_runs(&dir).unwrap();
        let ids: Vec<_> = runs.iter().map(|r| r.run_id.as_str()).collect();
        assert_eq!(ids, ["20261130-120000-bbbb", "20261130-100000-aaaa"]);
        assert!(list_runs(&t.path().join("nope")).unwrap().is_empty());
    }

    #[test]
    fn run_id_format() {
        let now = chrono::Local
            .with_ymd_and_hms(2026, 11, 30, 14, 25, 1)
            .unwrap();
        let id = new_run_id(now);
        assert!(id.starts_with("20261130-142501-"), "{id}");
        assert_eq!(id.len(), 20);
    }

    #[test]
    fn journal_dir_layout() {
        assert_eq!(
            journal_dir(Path::new(r"C:\lib")),
            PathBuf::from(r"C:\lib\.launcher\journal")
        );
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Rec2 {
        n: u32,
        s: String,
    }

    #[test]
    fn append_value_and_read_jsonl() {
        let t = tempfile::tempdir().unwrap();
        let mut j = Journal::create(t.path(), "v1").unwrap();
        let (r1, r2) = (
            Rec2 {
                n: 1,
                s: "a [x]".into(),
            },
            Rec2 {
                n: 2,
                s: "セーブ".into(),
            },
        );
        j.append_value(&r1).unwrap();
        j.append_value(&r2).unwrap();
        let path = j.path().to_path_buf();
        drop(j);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(br#"{"n":3,"s":"afgek"#).unwrap();
        drop(f);
        let (recs, corrupt) = read_jsonl::<Rec2>(&path).unwrap();
        assert_eq!(recs, vec![r1, r2]);
        assert_eq!(corrupt, 0);
    }

    #[test]
    fn read_jsonl_counts_corrupt_middle_line() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("x.jsonl");
        std::fs::write(
            &path,
            "{\"n\":1,\"s\":\"a\"}\nkapot\n{\"n\":2,\"s\":\"b\"}\n",
        )
        .unwrap();
        let (recs, corrupt) = read_jsonl::<Rec2>(&path).unwrap();
        assert_eq!((recs.len(), corrupt), (2, 1));
    }
}
