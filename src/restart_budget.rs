//! Local launcher crash-loop budget. The existing A/B and explicit update
//! paths are separate; only ordinary automatic starts consult this budget.
use std::{collections::VecDeque, time::{Duration, Instant}};

const RESTART_WINDOW: Duration = Duration::from_secs(300);
const RESTART_LIMIT: usize = 5;
pub(crate) const RESTART_COOLDOWN: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(crate) struct RestartBudget {
    failures: VecDeque<Instant>,
    until: Option<Instant>,
}

impl RestartBudget {
    pub(crate) fn can_start(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    /// Returns true exactly when entering a new cooldown.
    pub(crate) fn record_failure(&mut self, now: Instant) -> bool {
        if !self.can_start(now) {
            return false;
        }
        self.until = None;
        while self.failures.front().is_some_and(|at| now.saturating_duration_since(*at) >= RESTART_WINDOW) {
            self.failures.pop_front();
        }
        self.failures.push_back(now);
        if self.failures.len() >= RESTART_LIMIT {
            self.until = Some(now + RESTART_COOLDOWN);
            return true;
        }
        false
    }

    pub(crate) fn reset(&mut self) {
        self.failures.clear();
        self.until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifth_failure_pauses_automatic_starts_for_five_minutes_then_allows_recovery() {
        let start = Instant::now();
        let tick = |seconds| start + Duration::from_secs(seconds);
        let mut b = RestartBudget::default();
        for time in [0, 30, 60, 90] {
            assert!(b.can_start(tick(time)));
            assert!(!b.record_failure(tick(time)));
        }
        assert!(b.record_failure(tick(120)));
        assert!(!b.can_start(tick(121)));
        assert!(!b.record_failure(tick(130)), "cooldown cannot extend or log again");
        assert!(!b.can_start(tick(419)));
        assert!(b.can_start(tick(420)));
        assert!(!b.record_failure(tick(420)), "the old burst has expired");
        assert!(b.can_start(tick(421)));
    }

    #[test]
    fn isolated_failures_at_the_window_boundary_do_not_trigger_a_loop() {
        let start = Instant::now();
        let tick = |seconds| start + Duration::from_secs(seconds);
        let mut b = RestartBudget::default();
        for time in [0, 60, 120, 180, 300] {
            assert!(!b.record_failure(tick(time)));
        }
        assert!(b.can_start(tick(300)));
        assert!(b.record_failure(tick(325)), "five failures remain in the rolling window");
    }

    #[test]
    fn a_retained_or_newly_verified_slot_gets_a_clean_budget() {
        let start = Instant::now();
        let mut b = RestartBudget::default();
        for _ in 0..RESTART_LIMIT { b.record_failure(start); }
        assert!(!b.can_start(start));
        b.reset();
        assert!(b.can_start(start));
        assert!(!b.record_failure(start));
    }
}
