//! The tracker: follows running play sessions, writes checkpoints and books the play time via a
//! `SessionSink` as soon as a session is over.
//!
//! Mutex rule: the tracker lock is **never** held during `sink.commit`, `sink.ended`
//! or `sink.changed`. First copy the records to commit out of the list, release the lock, then the sink.
use super::clock::{CHECKPOINT_SECS, ClockState, SessionClock};
use super::proc::ProcessProbe;
use super::session::{ProcStamp, SessionRecord, remove_session, write_session};
use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Upper bound for the gap that is added when resuming after a restart.
const MAX_RESUME_GAP_SECS: i64 = 12 * 3600;
/// Upper bound on the number of stored process identities per session.
const MAX_PIDS: usize = 64;
/// How long a session started with MTool or Locale Emulator waits for the game process (monotonic seconds).
pub const WAIT_SECS: u64 = 10 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionState {
    Running,
    Grace,
    Pending,
    /// Started with MTool or Locale Emulator: waits until the game process appears (no session file yet).
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub library: PathBuf,
    pub game_folder: String,
    pub version_folder: String,
    pub started_at: i64,
    pub secs: u64,
    pub state: SessionState,
    pub note: Option<String>,
}

pub enum CommitResult {
    Done,
    /// Stays pending, with a Dutch reason.
    Retry(String),
}

pub trait SessionSink: Send + Sync {
    /// Books the play time; must be idempotent per session id.
    fn commit(&self, r: &SessionRecord, secs: u64) -> CommitResult;
    /// After a successful commit (fallback scan, events).
    fn ended(&self, r: &SessionRecord, secs: u64);
    /// The list of sessions has changed.
    fn changed(&self, views: Vec<SessionView>);
}

#[derive(Debug, Default, PartialEq)]
pub struct RecoverReport {
    pub resumed: usize,
    pub committed: usize,
    pub pending: usize,
    pub unreadable: Vec<PathBuf>,
}

struct Live {
    rec: SessionRecord,
    clock: SessionClock,
    probe: Box<dyn ProcessProbe>,
    last_checkpoint: u64,
    last_state: SessionState,
    /// Reason why the commit has not succeeded yet; `Some` means state Pending.
    pending: Option<String>,
    retry_at: u64,
    no_job: bool,
    /// A commit is running (outside the lock); `discard` then refuses.
    committing: bool,
    /// Message for the UI, e.g. that the session file could not be written.
    warn: Option<String>,
}

impl Live {
    fn new(
        rec: SessionRecord,
        clock: SessionClock,
        probe: Box<dyn ProcessProbe>,
        now_mono: u64,
    ) -> Live {
        Live {
            rec,
            clock,
            probe,
            last_checkpoint: now_mono,
            last_state: SessionState::Running,
            pending: None,
            retry_at: now_mono + CHECKPOINT_SECS,
            no_job: false,
            committing: false,
            warn: None,
        }
    }

    fn state(&self) -> SessionState {
        match self.clock.state {
            ClockState::Running => SessionState::Running,
            ClockState::Grace { .. } => SessionState::Grace,
            ClockState::Ended => SessionState::Pending,
        }
    }

    fn view(&self) -> SessionView {
        SessionView {
            id: self.rec.id.clone(),
            library: self.rec.library.clone(),
            game_folder: self.rec.game_folder.clone(),
            version_folder: self.rec.version_folder.clone(),
            started_at: self.rec.started_at,
            secs: self.clock.counted,
            state: self.state(),
            note: self.pending.clone().or(self.warn.clone()).or_else(|| {
                self.no_job
                    .then(|| crate::i18n::tr("track.note_no_job", &[]))
            }),
        }
    }

    fn checkpoint(&mut self, now_mono: u64, now_wall: i64) {
        self.rec.counted_secs = self.clock.counted;
        self.rec.last_seen = now_wall;
        self.warn = match write_session(&self.rec.library, &self.rec) {
            Ok(()) => None,
            Err(e) => {
                eprintln!("sessiebestand {} schrijven mislukt: {e}", self.rec.id);
                Some(crate::i18n::tr(
                    "track.session_file_failed",
                    &[("error", &e.to_string())],
                ))
            }
        };
        self.last_checkpoint = now_mono;
    }

    /// Is the game (still) running? Also updates the stored process identities.
    fn poll_alive(&mut self) -> bool {
        let job = self.probe.job_active();
        self.no_job = job.is_none();
        let mut alive = false;
        if job.is_some_and(|n| n > 0) {
            alive = true;
            let fresh = self.probe.job_pids();
            merge_pids(&mut self.rec.pids, fresh);
        }
        if !alive {
            let still = self.probe.alive(&self.rec.pids);
            if !still.is_empty() {
                alive = true;
                self.rec.pids = still;
            }
        }
        let in_grace = matches!(self.clock.state, ClockState::Grace { .. });
        if !alive && (in_grace || job.is_none() || self.rec.elevated) {
            let found = self.probe.running_under(&self.rec.version_root);
            if !found.is_empty() {
                alive = true;
                merge_pids(&mut self.rec.pids, found);
            }
        }
        alive
    }
}

fn merge_pids(pids: &mut Vec<ProcStamp>, fresh: Vec<ProcStamp>) {
    for p in fresh {
        if !pids.contains(&p) {
            pids.push(p);
        }
    }
    if pids.len() > MAX_PIDS {
        let cut = pids.len() - MAX_PIDS;
        pids.drain(..cut);
    }
}

/// A session waiting for the game process. Deliberately in memory only: there is no play time yet
/// and thus no session file. If no process appears under the version folder within `WAIT_SECS`,
/// it disappears without a trace; a launcher restart in that time also makes it lapse.
struct Waiting {
    rec: SessionRecord,
    probe: Box<dyn ProcessProbe>,
    since: u64,
    /// The folder of the starter tool (MTool, Locale Emulator): processes under it are that tool
    /// itself and never the game.
    ignore_dir: Option<PathBuf>,
}

/// To commit: (id, record, secs).
type CommitItem = (String, SessionRecord, u64);

pub struct Tracker {
    live: Mutex<Vec<Live>>,
    waiting: Mutex<Vec<Waiting>>,
}

impl Default for Tracker {
    fn default() -> Self {
        Tracker::new()
    }
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker {
            live: Mutex::new(Vec::new()),
            waiting: Mutex::new(Vec::new()),
        }
    }

    fn lock_waiting(&self) -> std::sync::MutexGuard<'_, Vec<Waiting>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits (without a session file) until a process appears under `rec.version_root`; then it becomes
    /// a regular session. After `WAIT_SECS` without a process the waiting session disappears.
    pub fn add_waiting(
        &self,
        rec: SessionRecord,
        probe: Box<dyn ProcessProbe>,
        now_mono: u64,
        ignore_dir: Option<PathBuf>,
    ) {
        self.lock_waiting().push(Waiting {
            rec,
            probe,
            since: now_mono,
            ignore_dir,
        });
    }

    /// Stops waiting (memory only: there is no file to delete).
    pub fn cancel_waiting(&self, id: &str) -> Result<(), String> {
        let mut w = self.lock_waiting();
        let pos = w
            .iter()
            .position(|x| x.rec.id == id)
            .ok_or_else(|| crate::i18n::tr("track.session_not_found", &[]))?;
        w.remove(pos);
        Ok(())
    }

    /// Links waiting sessions whose process is there and drops expired sessions.
    /// The wait-list lock stays held until the session is in `live` (order: waiting, then live),
    /// so a session is never in neither list. `true` if the list changed.
    fn tick_waiting(&self, now_mono: u64, now_wall: i64) -> bool {
        let mut w = self.lock_waiting();
        let mut changed = false;
        let mut i = 0;
        while i < w.len() {
            let found = w[i]
                .probe
                .running_under_except(&w[i].rec.version_root, w[i].ignore_dir.as_deref());
            if !found.is_empty() {
                let mut item = w.remove(i);
                item.rec.pids = found;
                item.rec.started_at = now_wall;
                item.rec.last_seen = now_wall;
                let warn = match write_session(&item.rec.library, &item.rec) {
                    Ok(()) => None,
                    Err(e) => {
                        eprintln!("sessiebestand {} schrijven mislukt: {e}", item.rec.id);
                        Some(crate::i18n::tr(
                            "track.session_file_failed",
                            &[("error", &e.to_string())],
                        ))
                    }
                };
                let clock = SessionClock::resume(now_mono, 0);
                let mut live = Live::new(item.rec, clock, item.probe, now_mono);
                live.warn = warn;
                self.lock().push(live);
                changed = true;
            } else if now_mono.saturating_sub(w[i].since) >= WAIT_SECS {
                w.remove(i);
                changed = true;
            } else {
                i += 1;
            }
        }
        changed
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Live>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes the session file first (if that fails: `Err`, nothing tracked), then tracks.
    pub fn add(
        &self,
        rec: SessionRecord,
        probe: Box<dyn ProcessProbe>,
        now_mono: u64,
    ) -> io::Result<()> {
        write_session(&rec.library, &rec)?;
        let clock = SessionClock::resume(now_mono, rec.counted_secs);
        self.lock().push(Live::new(rec, clock, probe, now_mono));
        Ok(())
    }

    /// Orphan files of `lib` that are not yet tracked: the same pid+start time is alive →
    /// resume with `counted + min(now_wall - last_seen, 12 h)`; a process under `version_root` →
    /// resume without a gap; `ended` or nothing active anymore → commit directly (or pending).
    pub fn recover(
        &self,
        lib: &Path,
        now_mono: u64,
        now_wall: i64,
        probe: &dyn Fn() -> Box<dyn ProcessProbe>,
        sink: &dyn SessionSink,
    ) -> RecoverReport {
        let mut report = RecoverReport::default();
        let (records, unreadable) = match super::session::load_sessions(lib) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("sessies laden mislukt: {e}");
                return report;
            }
        };
        report.unreadable = unreadable;
        let mut items: Vec<CommitItem> = Vec::new();
        let mut zero: Vec<String> = Vec::new();
        {
            let mut live = self.lock();
            for mut rec in records {
                if live.iter().any(|l| l.rec.id == rec.id) {
                    continue;
                }
                let p = probe();
                let mut resumed_counted = None;
                if !rec.ended {
                    let still = p.alive(&rec.pids);
                    if !still.is_empty() {
                        let gap = (now_wall - rec.last_seen).clamp(0, MAX_RESUME_GAP_SECS) as u64;
                        rec.pids = still;
                        resumed_counted = Some(rec.counted_secs + gap);
                    } else if !p.running_under(&rec.version_root).is_empty() {
                        resumed_counted = Some(rec.counted_secs);
                    }
                }
                if let Some(counted) = resumed_counted {
                    let clock = SessionClock::resume(now_mono, counted);
                    live.push(Live::new(rec, clock, p, now_mono));
                    report.resumed += 1;
                    continue;
                }
                let mut clock = SessionClock::resume(now_mono, rec.counted_secs);
                clock.finish();
                rec.ended = true;
                let secs = clock.countable();
                if secs == 0 {
                    zero.push(rec.id.clone());
                    continue;
                }
                if let Err(e) = write_session(lib, &rec) {
                    eprintln!("sessiebestand {} schrijven mislukt: {e}", rec.id);
                }
                items.push((rec.id.clone(), rec.clone(), secs));
                let mut l = Live::new(rec, clock, p, now_mono);
                l.committing = true;
                live.push(l);
            }
        }
        for id in zero {
            if let Err(e) = remove_session(lib, &id) {
                eprintln!("sessiebestand {id} wissen mislukt: {e}");
            }
        }
        let (done, pending) = self.commit_round(items, now_mono, sink);
        report.committed = done;
        report.pending = pending;
        sink.changed(self.views());
        report
    }

    /// One round (called every `POLL_SECS`).
    pub fn tick(&self, now_mono: u64, now_wall: i64, sink: &dyn SessionSink) {
        let mut items: Vec<CommitItem> = Vec::new();
        let mut dropped: Vec<(PathBuf, String)> = Vec::new();
        let waiting_changed = self.tick_waiting(now_mono, now_wall);
        {
            let mut live = self.lock();
            live.retain_mut(|l| {
                if l.clock.state == ClockState::Ended {
                    if l.pending.is_some() && now_mono >= l.retry_at {
                        l.committing = true;
                        items.push((l.rec.id.clone(), l.rec.clone(), l.clock.countable()));
                    }
                    return true;
                }
                let alive = l.poll_alive();
                let state = l.clock.tick(now_mono, alive);
                if state == ClockState::Ended {
                    l.rec.ended = true;
                    l.checkpoint(now_mono, now_wall);
                    let secs = l.clock.countable();
                    if secs == 0 {
                        dropped.push((l.rec.library.clone(), l.rec.id.clone()));
                        return false;
                    }
                    l.committing = true;
                    items.push((l.rec.id.clone(), l.rec.clone(), secs));
                } else if l.state() != l.last_state
                    || now_mono.saturating_sub(l.last_checkpoint) >= CHECKPOINT_SECS
                {
                    l.checkpoint(now_mono, now_wall);
                }
                l.last_state = l.state();
                true
            });
        }
        let any_dropped = !dropped.is_empty() || waiting_changed;
        let any_items = !items.is_empty();
        for (lib, id) in dropped {
            if let Err(e) = remove_session(&lib, &id) {
                eprintln!("sessiebestand {id} wissen mislukt: {e}");
            }
        }
        self.commit_round(items, now_mono, sink);
        // Also report the empty list, so the UI can release the last session.
        let views = self.views();
        if !views.is_empty() || any_dropped || any_items {
            sink.changed(views);
        }
    }

    /// Commit without the tracker lock; returns (succeeded, pending).
    fn commit_round(
        &self,
        items: Vec<CommitItem>,
        now_mono: u64,
        sink: &dyn SessionSink,
    ) -> (usize, usize) {
        let (mut done, mut pending) = (0, 0);
        for (id, rec, secs) in items {
            // A panic in the sink must not keep `committing` stuck: treat as Retry.
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink.commit(&rec, secs)))
                    .unwrap_or_else(|_| {
                        eprintln!("sessie {id}: interne fout bij het vastleggen, later opnieuw");
                        CommitResult::Retry(crate::i18n::tr("play.retry_internal", &[]))
                    });
            match outcome {
                CommitResult::Done => {
                    self.lock().retain(|l| l.rec.id != id);
                    if let Err(e) = remove_session(&rec.library, &id) {
                        eprintln!("sessiebestand {id} wissen mislukt: {e}");
                    }
                    sink.ended(&rec, secs);
                    done += 1;
                }
                CommitResult::Retry(reason) => {
                    if let Some(l) = self.lock().iter_mut().find(|l| l.rec.id == id) {
                        l.committing = false;
                        l.pending = Some(reason);
                        l.retry_at = now_mono + CHECKPOINT_SECS;
                    }
                    pending += 1;
                }
            }
        }
        (done, pending)
    }

    pub fn views(&self) -> Vec<SessionView> {
        let waiting = self.lock_waiting();
        let mut v: Vec<SessionView> = self.lock().iter().map(Live::view).collect();
        v.extend(waiting.iter().map(|w| SessionView {
            id: w.rec.id.clone(),
            library: w.rec.library.clone(),
            game_folder: w.rec.game_folder.clone(),
            version_folder: w.rec.version_folder.clone(),
            started_at: w.rec.started_at,
            secs: 0,
            state: SessionState::Waiting,
            note: Some(crate::i18n::tr("mtool.waiting_note", &[])),
        }));
        v
    }

    /// Is the game running (Running or Grace)?
    /// (A waiting MTool session counts: the game can start at any moment.)
    pub fn is_running(&self, lib: &Path, game_folder: &str, version_folder: &str) -> bool {
        let waiting = self.lock_waiting();
        waiting.iter().any(|w| {
            w.rec.library == lib
                && w.rec.game_folder == game_folder
                && w.rec.version_folder == version_folder
        }) || self.lock().iter().any(|l| {
            l.state() != SessionState::Pending
                && l.rec.library == lib
                && l.rec.game_folder == game_folder
                && l.rec.version_folder == version_folder
        })
    }

    pub fn any_active(&self) -> bool {
        let waiting = self.lock_waiting();
        !waiting.is_empty()
            || self
                .lock()
                .iter()
                .any(|l| l.state() != SessionState::Pending)
    }

    /// Discards a waiting session (Pending only): session file gone, removed from the list.
    pub fn discard(&self, id: &str) -> Result<(), String> {
        let mut live = self.lock();
        let pos = live
            .iter()
            .position(|l| l.rec.id == id)
            .ok_or_else(|| crate::i18n::tr("track.session_not_found", &[]))?;
        if live[pos].pending.is_none() || live[pos].committing {
            return Err(crate::i18n::tr("track.only_waiting", &[]));
        }
        remove_session(&live[pos].rec.library, id)
            .map_err(|e| crate::i18n::tr("track.delete_failed", &[("error", &e.to_string())]))?;
        live.remove(pos);
        Ok(())
    }

    /// Shutdown: write all checkpoints; the files stay for `recover` at the next start.
    pub fn flush(&self, now_wall: i64) {
        for l in self.lock().iter_mut() {
            l.rec.counted_secs = l.clock.counted;
            l.rec.last_seen = now_wall;
            if let Err(e) = write_session(&l.rec.library, &l.rec) {
                eprintln!("sessiebestand {} schrijven mislukt: {e}", l.rec.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::proc::FakeProbe;
    use crate::play::session::{load_sessions, sample, sessions_dir};
    use std::collections::HashSet;

    const ID: &str = "20261201-101500-00ab";

    #[derive(Default)]
    struct TestSink {
        commits: Mutex<Vec<(String, u64)>>,
        booked: Mutex<HashSet<String>>,
        ended: Mutex<Vec<String>>,
        retry: Mutex<Option<String>>,
        changes: Mutex<Vec<usize>>,
        panic_next: Mutex<bool>,
    }

    impl TestSink {
        fn booked_count(&self) -> usize {
            self.booked.lock().unwrap().len()
        }
    }

    impl SessionSink for TestSink {
        fn commit(&self, r: &SessionRecord, secs: u64) -> CommitResult {
            self.commits.lock().unwrap().push((r.id.clone(), secs));
            if std::mem::take(&mut *self.panic_next.lock().unwrap()) {
                panic!("testpaniek in sink.commit");
            }
            if let Some(reason) = self.retry.lock().unwrap().clone() {
                return CommitResult::Retry(reason);
            }
            self.booked.lock().unwrap().insert(r.id.clone());
            CommitResult::Done
        }
        fn ended(&self, r: &SessionRecord, _secs: u64) {
            self.ended.lock().unwrap().push(r.id.clone());
        }
        fn changed(&self, views: Vec<SessionView>) {
            self.changes.lock().unwrap().push(views.len());
        }
    }

    fn stamp(pid: u32) -> ProcStamp {
        ProcStamp { pid, created: 5 }
    }

    fn file_exists(lib: &Path, id: &str) -> bool {
        sessions_dir(lib).join(format!("{id}.json")).exists()
    }

    fn setup() -> (tempfile::TempDir, Tracker, FakeProbe, TestSink) {
        (
            tempfile::tempdir().unwrap(),
            Tracker::new(),
            FakeProbe::default(),
            TestSink::default(),
        )
    }

    fn ticks(t: &Tracker, from: u64, to: u64, sink: &TestSink) {
        let mut now = from;
        while now <= to {
            t.tick(now, 1_000 + now as i64, sink);
            now += 5;
        }
    }

    #[test]
    fn tracker_commits_once_at_end() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        assert!(t.is_running(lib, "Farm Dystopia", "v0.0.3"));
        ticks(&t, 5, 300, &sink);
        assert!(sink.commits.lock().unwrap().is_empty());
        *probe.job.lock().unwrap() = Some(0);
        ticks(&t, 305, 400, &sink);
        assert_eq!(*sink.commits.lock().unwrap(), vec![(ID.to_string(), 300)]);
        assert_eq!(*sink.ended.lock().unwrap(), vec![ID.to_string()]);
        assert!(!file_exists(lib, ID));
        assert!(!t.any_active());
        assert!(t.views().is_empty());
    }

    #[test]
    fn panic_in_commit_becomes_retry() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 100, &sink);
        *probe.job.lock().unwrap() = Some(0);
        *sink.panic_next.lock().unwrap() = true;
        ticks(&t, 105, 160, &sink);
        // The panic was caught: the session waits, `committing` is free (discarding works again)...
        assert_eq!(t.views().len(), 1);
        assert_eq!(t.views()[0].state, SessionState::Pending);
        assert!(file_exists(lib, ID));
        // ...and the next round after `retry_at` books it after all.
        ticks(&t, 165, 260, &sink);
        assert_eq!(sink.booked_count(), 1);
        assert!(t.views().is_empty());
        assert!(!file_exists(lib, ID));
    }

    #[test]
    fn waiting_session_attaches_when_process_appears() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        t.add_waiting(sample(ID, lib), Box::new(probe.clone()), 0, None);
        assert!(t.is_running(lib, "Farm Dystopia", "v0.0.3"));
        assert!(t.any_active());
        ticks(&t, 5, 60, &sink);
        // No process yet: waiting, no file, no play time.
        assert_eq!(t.views()[0].state, SessionState::Waiting);
        assert!(!file_exists(lib, ID));
        *probe.under.lock().unwrap() = vec![stamp(42)];
        ticks(&t, 65, 100, &sink);
        assert_eq!(t.views()[0].state, SessionState::Running);
        assert!(file_exists(lib, ID));
        let (recs, _) = load_sessions(lib).unwrap();
        assert_eq!(recs[0].pids, vec![stamp(42)]);
        // Then a regular session: books the play time at the end, once.
        probe.under.lock().unwrap().clear();
        ticks(&t, 105, 200, &sink);
        assert_eq!(sink.booked_count(), 1);
        assert!(sink.commits.lock().unwrap()[0].1 > 0);
        assert!(!file_exists(lib, ID));
        assert!(t.views().is_empty());
    }

    #[test]
    fn waiting_session_expires_after_10_min() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        t.add_waiting(sample(ID, lib), Box::new(probe.clone()), 0, None);
        ticks(&t, 5, WAIT_SECS - 5, &sink);
        assert_eq!(t.views().len(), 1);
        assert!(t.is_running(lib, "Farm Dystopia", "v0.0.3"));
        ticks(&t, WAIT_SECS, WAIT_SECS + 10, &sink);
        assert!(t.views().is_empty());
        assert!(!t.is_running(lib, "Farm Dystopia", "v0.0.3"));
        assert!(!t.any_active());
        assert!(sink.commits.lock().unwrap().is_empty());
        assert!(!file_exists(lib, ID));
        assert!(load_sessions(lib).unwrap().0.is_empty());
        // The UI has been told that the list is empty.
        assert_eq!(sink.changes.lock().unwrap().last(), Some(&0));
    }

    #[test]
    fn cancelled_waiting_session_frees_the_game() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        t.add_waiting(sample(ID, lib), Box::new(probe.clone()), 0, None);
        ticks(&t, 5, 30, &sink);
        assert!(t.cancel_waiting("nope").is_err());
        t.cancel_waiting(ID).unwrap();
        assert!(t.views().is_empty());
        assert!(!t.is_running(lib, "Farm Dystopia", "v0.0.3"));
        assert!(!t.any_active());
        assert!(!file_exists(lib, ID));
        // A process that appears later is no longer linked.
        *probe.under.lock().unwrap() = vec![stamp(42)];
        ticks(&t, 35, 60, &sink);
        assert!(t.views().is_empty());
    }

    #[test]
    fn waiting_session_ignores_mtool_processes() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        let mtool = lib
            .join("common")
            .join("Farm Dystopia")
            .join("v0.0.3")
            .join("MTool");
        let game = lib
            .join("common")
            .join("Farm Dystopia")
            .join("v0.0.3")
            .join("G.exe");
        *probe.paths.lock().unwrap() = vec![
            (stamp(7), mtool.join("Tool").join("MTool.exe")),
            (stamp(42), game),
        ];
        t.add_waiting(sample(ID, lib), Box::new(probe.clone()), 0, Some(mtool));
        // Only MTool is running (itself under the version folder): keeps waiting.
        *probe.under.lock().unwrap() = vec![stamp(7)];
        ticks(&t, 5, 30, &sink);
        assert_eq!(t.views()[0].state, SessionState::Waiting);
        assert!(!file_exists(lib, ID));
        // Then the game appears: links only to the game.
        *probe.under.lock().unwrap() = vec![stamp(7), stamp(42)];
        ticks(&t, 35, 40, &sink);
        let (recs, _) = load_sessions(lib).unwrap();
        assert_eq!(recs[0].pids, vec![stamp(42)]);
    }

    #[test]
    fn waiting_session_ignores_locale_emulator_processes() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        let root = lib.join("common").join("Farm Dystopia").join("v0.0.3");
        let le = root.join("LocaleEmulator");
        *probe.paths.lock().unwrap() = vec![
            (stamp(7), le.join("LEProc.exe")),
            (stamp(42), root.join("G.exe")),
        ];
        t.add_waiting(sample(ID, lib), Box::new(probe.clone()), 0, Some(le));
        *probe.under.lock().unwrap() = vec![stamp(7)];
        ticks(&t, 5, 30, &sink);
        assert_eq!(t.views()[0].state, SessionState::Waiting);
        *probe.under.lock().unwrap() = vec![stamp(7), stamp(42)];
        ticks(&t, 35, 40, &sink);
        let (recs, _) = load_sessions(lib).unwrap();
        assert_eq!(recs[0].pids, vec![stamp(42)]);
    }

    #[test]
    fn attach_with_unwritable_session_file_shows_a_warning() {
        let (dir, t, probe, sink) = setup();
        // Library does not exist as a folder: the session file cannot be written.
        let lib = dir.path().join("niet-een-map");
        std::fs::write(&lib, "x").unwrap();
        t.add_waiting(sample(ID, &lib), Box::new(probe.clone()), 0, None);
        *probe.under.lock().unwrap() = vec![stamp(42)];
        ticks(&t, 5, 10, &sink);
        let v = t.views();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].state, SessionState::Running);
        assert!(v[0].note.is_some());
    }

    #[test]
    fn tracker_checkpoints_every_minute() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 125, &sink);
        let (recs, _) = load_sessions(lib).unwrap();
        assert!(recs[0].counted_secs >= 120);
    }

    #[test]
    fn tracker_follows_children_via_pids() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(0);
        probe.alive.lock().unwrap().push(stamp(42));
        let mut rec = sample(ID, lib);
        rec.pids = vec![stamp(42)];
        t.add(rec, Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 100, &sink);
        assert_eq!(t.views()[0].state, SessionState::Running);
        assert_eq!(t.views()[0].secs, 100);
    }

    #[test]
    fn tracker_restart_detected_by_path() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 50, &sink);
        *probe.job.lock().unwrap() = Some(0);
        ticks(&t, 55, 65, &sink);
        assert_eq!(t.views()[0].state, SessionState::Grace);
        assert!(t.is_running(lib, "Farm Dystopia", "v0.0.3"));
        probe.under.lock().unwrap().push(stamp(77));
        ticks(&t, 70, 100, &sink);
        assert_eq!(t.views()[0].state, SessionState::Running);
        assert!(sink.commits.lock().unwrap().is_empty());
    }

    #[test]
    fn recover_orphan_commits_once() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        let mut rec = sample(ID, lib);
        rec.counted_secs = 120;
        rec.pids = vec![stamp(9)];
        write_session(lib, &rec).unwrap();
        let p = probe.clone();
        let report = t.recover(lib, 0, 5_000, &move || Box::new(p.clone()), &sink);
        assert_eq!(
            (report.resumed, report.committed, report.pending),
            (0, 1, 0)
        );
        assert_eq!(*sink.commits.lock().unwrap(), vec![(ID.to_string(), 120)]);
        assert!(!file_exists(lib, ID));
        let p = probe.clone();
        let again = t.recover(lib, 0, 5_000, &move || Box::new(p.clone()), &sink);
        assert_eq!(again, RecoverReport::default());

        // Crash between commit and deletion: the file is still there, the sink deduplicates.
        write_session(lib, &rec).unwrap();
        let p = probe.clone();
        t.recover(lib, 0, 5_000, &move || Box::new(p.clone()), &sink);
        assert_eq!(sink.commits.lock().unwrap().len(), 2);
        assert_eq!(sink.booked_count(), 1);
    }

    #[test]
    fn recover_resumes_live_process_with_gap() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        probe.alive.lock().unwrap().push(stamp(9));
        let mut rec = sample(ID, lib);
        rec.counted_secs = 120;
        rec.last_seen = 9_400;
        rec.pids = vec![stamp(9)];
        write_session(lib, &rec).unwrap();
        let p = probe.clone();
        let report = t.recover(lib, 0, 10_000, &move || Box::new(p.clone()), &sink);
        assert_eq!(report.resumed, 1);
        assert_eq!(t.views()[0].secs, 720);
        assert!(file_exists(lib, ID));

        // Only a path hit: resume without a gap.
        let dir2 = tempfile::tempdir().unwrap();
        let lib = dir2.path();
        let t2 = Tracker::new();
        let probe2 = FakeProbe::default();
        probe2.under.lock().unwrap().push(stamp(11));
        let mut rec2 = sample("20261201-101500-00ac", lib);
        rec2.counted_secs = 60;
        rec2.last_seen = 1;
        write_session(lib, &rec2).unwrap();
        let p2 = probe2.clone();
        let report = t2.recover(lib, 0, 100_000, &move || Box::new(p2.clone()), &sink);
        assert_eq!(report.resumed, 1);
        assert_eq!(
            t2.views().iter().find(|v| v.id == rec2.id).unwrap().secs,
            60
        );
    }

    #[test]
    fn recover_caps_gap_at_twelve_hours() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        probe.alive.lock().unwrap().push(stamp(9));
        let mut rec = sample(ID, lib);
        rec.last_seen = 0;
        rec.pids = vec![stamp(9)];
        write_session(lib, &rec).unwrap();
        let p = probe.clone();
        t.recover(lib, 0, 10_000_000, &move || Box::new(p.clone()), &sink);
        assert_eq!(t.views()[0].secs, 12 * 3600);
    }

    #[test]
    fn pending_session_survives_restart() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *sink.retry.lock().unwrap() = Some("game.json is beschadigd".into());
        let mut rec = sample(ID, lib);
        rec.counted_secs = 300;
        write_session(lib, &rec).unwrap();
        let p = probe.clone();
        let report = t.recover(lib, 0, 5_000, &move || Box::new(p.clone()), &sink);
        assert_eq!((report.committed, report.pending), (0, 1));
        let v = &t.views()[0];
        assert_eq!(v.state, SessionState::Pending);
        assert_eq!(v.note.as_deref(), Some("game.json is beschadigd"));
        assert!(file_exists(lib, ID));
        assert!(!t.is_running(lib, "Farm Dystopia", "v0.0.3"));

        let t2 = Tracker::new();
        let p = probe.clone();
        let again = t2.recover(lib, 0, 6_000, &move || Box::new(p.clone()), &sink);
        assert_eq!(again.pending, 1);
        assert_eq!(t2.views()[0].state, SessionState::Pending);

        t2.discard(ID).unwrap();
        assert!(!file_exists(lib, ID));
        assert!(t2.views().is_empty());
    }

    #[test]
    fn discard_refuses_running_session() {
        let (dir, t, probe, _sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        assert!(t.discard(ID).is_err());
        assert!(file_exists(lib, ID));
        assert!(t.discard("20261201-101500-ffff").is_err());
    }

    #[test]
    fn pending_retries_after_a_minute() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 100, &sink);
        *probe.job.lock().unwrap() = Some(0);
        *sink.retry.lock().unwrap() = Some("vergrendeld".into());
        ticks(&t, 105, 130, &sink);
        assert_eq!(t.views()[0].state, SessionState::Pending);
        assert_eq!(sink.commits.lock().unwrap().len(), 1);
        *sink.retry.lock().unwrap() = None;
        ticks(&t, 135, 200, &sink);
        assert_eq!(sink.commits.lock().unwrap().len(), 2);
        assert!(t.views().is_empty());
        assert!(!file_exists(lib, ID));
    }

    #[test]
    fn short_session_is_dropped_without_commit() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 5, &sink);
        *probe.job.lock().unwrap() = Some(0);
        ticks(&t, 10, 40, &sink);
        assert!(sink.commits.lock().unwrap().is_empty());
        assert!(!file_exists(lib, ID));
        assert!(t.views().is_empty());
        assert_eq!(sink.changes.lock().unwrap().last(), Some(&0));
    }

    #[test]
    fn committed_last_session_emits_empty_list() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 100, &sink);
        *probe.job.lock().unwrap() = Some(0);
        ticks(&t, 105, 140, &sink);
        assert_eq!(sink.changes.lock().unwrap().last(), Some(&0));
    }

    #[test]
    fn discard_refuses_while_committing() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 100, &sink);
        *probe.job.lock().unwrap() = Some(0);
        *sink.retry.lock().unwrap() = Some("x".into());
        ticks(&t, 105, 130, &sink);
        t.lock()[0].committing = true;
        assert!(t.discard(ID).is_err());
        t.lock()[0].committing = false;
        t.discard(ID).unwrap();
    }

    #[test]
    fn flush_keeps_files() {
        let (dir, t, probe, sink) = setup();
        let lib = dir.path();
        *probe.job.lock().unwrap() = Some(1);
        t.add(sample(ID, lib), Box::new(probe.clone()), 0).unwrap();
        ticks(&t, 5, 40, &sink);
        t.flush(7_777);
        let (recs, _) = load_sessions(lib).unwrap();
        assert_eq!(recs[0].counted_secs, 40);
        assert_eq!(recs[0].last_seen, 7_777);
    }
}
