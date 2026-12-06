//! Pure session clock: monotonic seconds come from outside, so it can be fully tested with a fake clock.

pub const POLL_SECS: u64 = 5;
pub const GRACE_SECS: u64 = 20;
pub const MIN_SESSION_SECS: u64 = 10;
pub const MAX_STEP_SECS: u64 = 30;
pub const CHECKPOINT_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockState {
    Running,
    Grace { since: u64 },
    Ended,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionClock {
    pub counted: u64,
    pub state: ClockState,
    last_tick: u64,
}

impl SessionClock {
    pub fn start(now: u64) -> SessionClock {
        SessionClock::resume(now, 0)
    }

    /// Resume after a restart with already counted seconds.
    pub fn resume(now: u64, counted: u64) -> SessionClock {
        SessionClock {
            counted,
            state: ClockState::Running,
            last_tick: now,
        }
    }

    /// `alive`: adds `min(now - last_tick, MAX_STEP_SECS)` (on return from Grace only the
    /// last step; the grace time itself does not count). `!alive`: Running goes to Grace; Grace longer
    /// than `GRACE_SECS` becomes Ended. Ended stays Ended.
    pub fn tick(&mut self, now: u64, alive: bool) -> ClockState {
        let step = now.saturating_sub(self.last_tick).min(MAX_STEP_SECS);
        self.last_tick = self.last_tick.max(now);
        match self.state {
            ClockState::Ended => {}
            _ if alive => {
                self.counted += step;
                self.state = ClockState::Running;
            }
            ClockState::Running => self.state = ClockState::Grace { since: now },
            ClockState::Grace { since } => {
                if now.saturating_sub(since) > GRACE_SECS {
                    self.state = ClockState::Ended;
                }
            }
        }
        self.state
    }

    /// The seconds to book: `counted` if it is at least `MIN_SESSION_SECS`, otherwise 0.
    pub fn countable(&self) -> u64 {
        if self.counted >= MIN_SESSION_SECS {
            self.counted
        } else {
            0
        }
    }

    /// Marks the session as finished (e.g. after restoring a file with `ended`).
    pub fn finish(&mut self) {
        self.state = ClockState::Ended;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_alive(c: &mut SessionClock, from: u64, to: u64) {
        let mut t = from;
        while t <= to {
            c.tick(t, true);
            t += POLL_SECS;
        }
    }

    #[test]
    fn clock_counts_running_time() {
        let mut c = SessionClock::start(0);
        run_alive(&mut c, 5, 600);
        assert_eq!(c.counted, 600);
        assert_eq!(c.countable(), 600);
    }

    #[test]
    fn clock_grace_restart_is_one_session() {
        let mut c = SessionClock::start(0);
        run_alive(&mut c, 5, 100);
        for t in [105, 110, 115] {
            assert!(matches!(c.tick(t, false), ClockState::Grace { .. }));
        }
        assert_eq!(c.tick(120, true), ClockState::Running);
        assert_eq!(c.counted, 105);
        run_alive(&mut c, 125, 200);
        assert_eq!(c.counted, 185);
    }

    #[test]
    fn clock_ends_after_grace() {
        let mut c = SessionClock::start(0);
        run_alive(&mut c, 5, 100);
        assert_eq!(c.tick(105, false), ClockState::Grace { since: 105 });
        assert_eq!(c.tick(125, false), ClockState::Grace { since: 105 });
        assert_eq!(c.tick(130, false), ClockState::Ended);
        assert_eq!(c.counted, 100);
        assert_eq!(c.tick(135, true), ClockState::Ended);
        assert_eq!(c.counted, 100);
    }

    #[test]
    fn clock_sleep_gap_not_counted() {
        let mut c = SessionClock::start(0);
        run_alive(&mut c, 5, 60);
        c.tick(3660, true);
        assert_eq!(c.counted, 90);
    }

    #[test]
    fn clock_short_session_not_counted() {
        let mut c = SessionClock::start(0);
        run_alive(&mut c, 5, 5);
        c.tick(8, true);
        c.tick(13, false);
        c.tick(40, false);
        assert_eq!(c.state, ClockState::Ended);
        assert_eq!(c.counted, 8);
        assert_eq!(c.countable(), 0);
    }
}
