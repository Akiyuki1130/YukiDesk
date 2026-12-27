use serde_json::Value;
use std::time::{Duration, Instant};

const MAX: Duration = Duration::from_secs(720 * 60);

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(super) enum State {
    #[default]
    Idle,
    Running(Instant),
    Paused,
    Done,
}

#[derive(Default)]
pub(super) struct Timer {
    pub state: State,
    initial: Duration,
    total: Duration,
    elapsed: Duration,
}

impl Timer {
    pub fn start(&mut self, seconds: u64, now: Instant) {
        let duration = Duration::from_secs(seconds.clamp(1, MAX.as_secs()));
        *self = Self {
            initial: duration,
            total: duration,
            state: State::Running(now),
            elapsed: Duration::ZERO,
        };
    }

    pub fn repeat(&mut self, now: Instant) {
        self.start(self.initial.as_secs(), now)
    }

    pub fn toggle(&mut self, now: Instant) {
        match self.state {
            State::Running(_) if !self.remaining(now).is_zero() => {
                self.elapsed = self.passed(now);
                self.state = State::Paused;
            }
            State::Paused => self.state = State::Running(now),
            _ => {}
        }
    }

    pub fn extend(&mut self, now: Instant) {
        if !matches!(self.state, State::Running(_) | State::Paused) {
            return;
        }
        let left = self.remaining(now);
        if !left.is_zero() {
            self.total += (MAX.saturating_sub(left)).min(Duration::from_secs(60));
        }
    }

    fn passed(&self, now: Instant) -> Duration {
        match self.state {
            State::Running(start) => self.elapsed + now.saturating_duration_since(start),
            State::Done => self.total,
            _ => self.elapsed,
        }
    }

    fn remaining(&self, now: Instant) -> Duration {
        self.total.saturating_sub(self.passed(now))
    }

    pub fn progress(&self, now: Instant) -> f32 {
        if self.total.is_zero() {
            0.
        } else {
            (self.passed(now).as_secs_f32() / self.total.as_secs_f32()).min(1.)
        }
    }

    pub fn display(&self, now: Instant) -> String {
        if self.state == State::Done {
            return format_seconds(self.total.as_secs());
        }
        let left = self.remaining(now);
        format_seconds(left.as_secs() + u64::from(left.subsec_nanos() != 0))
    }

    pub fn tick(&mut self, now: Instant, _date: i32, _s: &mut Value) -> bool {
        if !matches!(self.state, State::Running(_)) || !self.remaining(now).is_zero() {
            return false;
        }
        self.state = State::Done;
        true
    }
}

pub(super) fn format_seconds(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn countdown_pauses_extends_and_notifies_once() {
        let mut t = Timer::default();
        let mut s = json!({});
        let start = Instant::now();
        t.start(180, start);
        assert_eq!(t.display(start), "03:00");
        t.toggle(start + Duration::from_secs(30));
        assert_eq!(t.state, State::Paused);
        t.toggle(start + Duration::from_secs(90));
        assert!(!t.tick(start + Duration::from_secs(239), 20260217, &mut s));
        assert!(t.tick(start + Duration::from_secs(240), 20260217, &mut s));
        assert!(!t.tick(start + Duration::from_secs(241), 20260217, &mut s));
        assert_eq!(t.state, State::Done);
    }

    #[test]
    fn extend_caps_at_twelve_hours() {
        let mut t = Timer::default();
        let start = Instant::now();
        t.start(MAX.as_secs(), start);
        t.extend(start);
        assert_eq!(t.display(start), "12:00:00");
    }
}
