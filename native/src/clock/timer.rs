use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MAX: Duration = Duration::from_secs(720 * 60);
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    #[default]
    Focus,
    Rest,
    Custom,
    Watch,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Focus => "专注",
            Self::Rest => "休息",
            Self::Custom => "倒计时",
            Self::Watch => "秒表",
        }
    }
    pub fn minutes(self, s: &Value) -> u64 {
        let (key, default, max) = match self {
            Self::Focus => ("FocusMinutes", 25., 120),
            Self::Rest => ("BreakMinutes", 5., 60),
            _ => return 0,
        };
        (s[key].as_f64().unwrap_or(default) as u64).clamp(1, max)
    }
}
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
    pub kind: Kind,
    initial: Duration,
    total: Duration,
    elapsed: Duration,
    pub lap: Option<Duration>,
}

pub(super) fn today(s: &Value, date: i32) -> (u64, u64) {
    let stats = &s["FocusToday"];
    if stats["Date"] == date {
        (
            stats["Sessions"].as_u64().unwrap_or(0),
            stats["Seconds"].as_u64().unwrap_or(0),
        )
    } else {
        (0, 0)
    }
}

impl Timer {
    pub fn start(&mut self, kind: Kind, seconds: u64, now: Instant) {
        let duration = if kind == Kind::Watch {
            Duration::ZERO
        } else {
            Duration::from_secs(seconds.clamp(1, MAX.as_secs()))
        };
        *self = Self {
            kind,
            initial: duration,
            total: duration,
            state: State::Running(now),
            ..Default::default()
        };
    }
    pub fn repeat(&mut self, now: Instant) {
        self.start(self.kind, self.initial.as_secs(), now)
    }
    pub fn toggle(&mut self, now: Instant) {
        match self.state {
            State::Running(_) if self.kind == Kind::Watch || !self.remaining(now).is_zero() => {
                self.elapsed = self.passed(now);
                self.state = State::Paused;
            }
            State::Paused => self.state = State::Running(now),
            _ => {}
        }
    }
    pub fn extend_or_lap(&mut self, now: Instant) {
        if !matches!(self.state, State::Running(_) | State::Paused) {
            return;
        }
        if self.kind == Kind::Watch {
            self.lap = Some(self.passed(now));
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
        if self.kind == Kind::Watch {
            self.passed(now).as_secs_f32() % 60. / 60.
        } else if self.total.is_zero() {
            0.
        } else {
            (self.passed(now).as_secs_f32() / self.total.as_secs_f32()).min(1.)
        }
    }
    pub fn display(&self, now: Instant) -> String {
        if self.kind == Kind::Watch {
            return format_seconds(self.passed(now).as_secs());
        }
        if self.state == State::Done {
            return format_seconds(self.total.as_secs());
        }
        let left = self.remaining(now);
        format_seconds(left.as_secs() + u64::from(left.subsec_nanos() != 0))
    }
    pub fn tick(&mut self, now: Instant, date: i32, s: &mut Value) -> bool {
        if self.kind == Kind::Watch
            || !matches!(self.state, State::Running(_))
            || !self.remaining(now).is_zero()
        {
            return false;
        }
        self.state = State::Done;
        if self.kind == Kind::Focus {
            let (sessions, seconds) = today(s, date);
            s["FocusToday"] = json!({"Date":date,"Sessions":sessions.saturating_add(1),"Seconds":seconds.saturating_add(self.total.as_secs())});
        }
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
    #[test]
    fn focused_seconds_exclude_pause_and_notify_once() {
        let day = 20261221;
        let t = Instant::now();
        let time = |n| t + Duration::from_secs(n);
        let mut timer = Timer::default();
        let mut s = json!({});
        timer.start(Kind::Focus, 60, t);
        timer.toggle(time(20));
        timer.extend_or_lap(time(90));
        assert_eq!(timer.display(time(180)), "01:40");
        assert!(!timer.tick(time(200), day, &mut s));
        timer.toggle(time(230));
        assert!(!timer.tick(time(329), day, &mut s));
        assert!(timer.tick(time(330), day, &mut s));
        assert!(!timer.tick(time(340), day, &mut s));
        assert_eq!(today(&s, day), (1, 120));
        assert_eq!(today(&s, day + 1), (0, 0));
        timer.repeat(time(400));
        assert_eq!(timer.display(time(400)), "01:00");
        assert!(timer.tick(time(460), day, &mut s));
        assert_eq!(today(&s, day), (2, 180));
    }
    #[test]
    fn watch_and_caps() {
        let t = Instant::now();
        let mut timer = Timer::default();
        let mut s = json!({});
        timer.start(Kind::Custom, 999999, t);
        timer.extend_or_lap(t);
        assert_eq!(timer.display(t), "12:00:00");
        timer.start(Kind::Watch, 0, t);
        let later = t + Duration::from_secs(2);
        timer.extend_or_lap(later);
        timer.toggle(later);
        assert_eq!(timer.lap, Some(Duration::from_secs(2)));
        assert_eq!(timer.display(later + MAX), "00:02");
        assert!(!timer.tick(later + MAX, 0, &mut s));
        assert_eq!(s, json!({}));
    }
}
