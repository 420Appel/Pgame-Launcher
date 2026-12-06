//! Daily background update check: every 10 minutes check whether the last run was 24 hours
//! ago or longer. Never runs on a read-only library; the app does not have to stand still
//! (the metadata worker has its own limiter).

use super::run::read_state;
use crate::commands::{AppState, lock};

pub const DAY_SECS: i64 = 24 * 3600;
pub const POLL_SECS: u64 = 600;
/// After a failed run (no source answered), retry at most this often.
pub const RETRY_SECS: i64 = 30 * 60;

/// Is it time for a new run?
pub fn is_due(last_run: Option<i64>, now: i64) -> bool {
    // A last run in the future (clock changed) counts as expired.
    last_run.is_none_or(|t| t > now || now - t >= DAY_SECS)
}

/// Is it time for a new attempt: the run has expired and the last attempt was at least
/// 30 minutes ago (so that a failed run does not start over every 10 minutes).
pub fn is_due_with_attempt(last_run: Option<i64>, last_attempt: Option<i64>, now: i64) -> bool {
    is_due(last_run, now) && last_attempt.is_none_or(|t| t > now || now - t >= RETRY_SECS)
}

/// Must a run start now? No without a library, on read-only, or if one is already running.
pub fn should_run(state: &AppState, now: i64) -> bool {
    if state
        .updates
        .running
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return false;
    }
    let Ok(guard) = lock(state) else {
        return false;
    };
    let Some(lib) = guard.as_ref() else {
        return false;
    };
    if lib.read_only() {
        return false;
    }
    let f = read_state(lib.root());
    is_due_with_attempt(f.last_run, f.last_attempt, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    use crate::updates::run::{CheckFile, state_path};

    #[test]
    fn due_rules() {
        let now = 10 * DAY_SECS;
        assert!(is_due(None, now));
        assert!(!is_due(Some(now - 1), now));
        assert!(!is_due(Some(now - DAY_SECS + 1), now));
        assert!(is_due(Some(now - DAY_SECS), now));
        assert!(is_due(Some(now + 5), now), "klok teruggezet");
    }

    #[test]
    fn should_run_follows_state_file_and_read_only() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path(), "pc-a").unwrap();
        let st = AppState::new(d.path().join("cfg"), Some(lib), None);
        let now = 100 * DAY_SECS;
        assert!(should_run(&st, now), "nog nooit gelopen");
        std::fs::create_dir_all(d.path().join(".launcher")).unwrap();
        let f = CheckFile {
            last_run: Some(now - 3600),
            ..Default::default()
        };
        std::fs::write(state_path(d.path()), serde_json::to_string(&f).unwrap()).unwrap();
        assert!(!should_run(&st, now));
        assert!(should_run(&st, now + DAY_SECS));
        // Read-only: never.
        let ro = Library::open(d.path(), "pc-b").unwrap();
        assert!(ro.read_only());
        let st2 = AppState::new(d.path().join("cfg2"), Some(ro), None);
        assert!(!should_run(&st2, now + 10 * DAY_SECS));
        // No library: never.
        let st3 = AppState::new(d.path().join("cfg3"), None, None);
        assert!(!should_run(&st3, now));
        // A run is already in progress.
        st.updates
            .running
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!should_run(&st, now + 10 * DAY_SECS));
    }
}
