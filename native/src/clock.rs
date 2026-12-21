//! 时钟与日期、无独立定时线程的计时器。状态由主程序持有，面板关闭后继续计时。
mod calendar;
mod platform;
mod timer;
mod years;

use crate::draw::Canvas;
use calendar::{Date, WEEK};
pub use platform::zones;
use serde_json::Value;
use std::time::{Duration, Instant};
use timer::{Kind, State, Timer, format_seconds, today};
use windows::Win32::{
    Foundation::{HWND, LPARAM, SYSTEMTIME, WPARAM},
    System::SystemInformation::GetLocalTime,
    UI::WindowsAndMessaging::{WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL},
};

#[derive(Default)]
pub struct Clock {
    pub hwnd: HWND,
    timer: Timer,
    chosen: Option<Date>,
    copied: Option<(Instant, bool)>,
    editor: Option<Editor>,
}

struct Editor {
    minutes: u32,
    seconds: u32,
    editing_seconds: bool,
    fresh: bool,
}

impl Editor {
    fn seconds(&self) -> u64 {
        (self.minutes * 60 + self.seconds) as u64
    }
    fn select(&mut self, seconds: bool) {
        self.editing_seconds = seconds;
        self.fresh = true;
    }
    fn adjust(&mut self, amount: i32) {
        let field = if self.editing_seconds {
            &mut self.seconds
        } else {
            &mut self.minutes
        };
        *field = field
            .saturating_add_signed(amount)
            .min(if self.editing_seconds { 59 } else { 720 });
        if self.minutes == 720 {
            self.seconds = 0;
        }
        self.fresh = true;
    }
    fn digit(&mut self, key: u32) {
        let target = if self.editing_seconds {
            &mut self.seconds
        } else {
            &mut self.minutes
        };
        let n = if key == 8 {
            *target / 10
        } else {
            if self.fresh {
                *target = 0;
            }
            *target * 10 + key % 16
        };
        if n <= if self.editing_seconds { 59 } else { 720 } {
            *target = n;
        }
        if self.minutes == 720 {
            self.seconds = 0;
        }
        self.fresh = false;
    }
}

fn local() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}
fn time(t: SYSTEMTIME, seconds: bool) -> String {
    let mut result = format!("{:02}:{:02}", t.wHour, t.wMinute);
    if seconds {
        result.push_str(&format!(":{:02}", t.wSecond));
    }
    result
}

impl Clock {
    pub fn label(&self, s: &Value) -> String {
        self.label_at(s, local())
    }
    fn label_at(&self, s: &Value, now: SYSTEMTIME) -> String {
        let mut result = time(now, s["ShowSeconds"].as_bool().unwrap_or(true));
        if s["ShowDate"] == true {
            result.push_str(&format!("  {}月{}日", now.wMonth, now.wDay));
        }
        if s["ShowWeekday"] == true {
            result.push_str(&format!("  周{}", WEEK[Date::from(now).weekday()]));
        }
        let timer = &self.timer;
        match timer.state {
            State::Idle => {}
            State::Done => result.push_str(&format!("  {}结束", timer.kind.label())),
            _ => {
                let status = if timer.state == State::Paused {
                    "暂停"
                } else {
                    timer.kind.label()
                };
                result.push_str(&format!("  {} {}", status, timer.display(Instant::now())));
            }
        }
        result
    }

    pub fn tick(&mut self, s: &mut Value) -> bool {
        self.timer
            .tick(Instant::now(), Date::from(local()).key(), s)
    }

    pub fn draw(&mut self, c: &Canvas, s: &Value) {
        let now = local();
        let date = Date::from(now);
        let selected = self.chosen.unwrap_or(date);
        c.text(&time(now, true), 22., 8., 208., 42., 28., c.fg, true);
        let label = match self
            .copied
            .filter(|(t, _)| t.elapsed() < Duration::from_millis(1500))
        {
            Some((_, true)) => "已复制",
            Some((_, false)) => "复制失败",
            _ => "复制日期时间",
        };
        button(c, 245., 14., 136., 32., label, false);
        c.text(&selected.caption(), 22., 49., 357., 25., 13., c.fg, false);
        let zone = s["SecondTimeZoneId"].as_str().unwrap_or("");
        let info = platform::secondary(zone).unwrap_or_else(|| {
            if selected == date {
                "选择日期查看农历与节气".into()
            } else {
                "点击月份回到今天".into()
            }
        });
        c.text(&info, 22., 74., 357., 22., 12., c.sub, false);
        calendar(c, date, selected);
        if let Some(edit) = &self.editor {
            edit.draw(c);
        } else {
            timer(c, &self.timer, s, date);
        }
    }

    pub fn event(
        &mut self,
        msg: u32,
        w: WPARAM,
        _l: LPARAM,
        x: f32,
        y: f32,
        s: &mut Value,
    ) -> bool {
        let now = Instant::now();
        let t = local();
        let date = Date::from(t);
        let selected = self.chosen.unwrap_or(date);
        let key = w.0 as u32;
        let wheel = if (w.0 >> 16) as i16 > 0 { 1 } else { -1 };
        if msg == WM_MOUSEWHEEL && (105.0..350.).contains(&y) {
            self.chosen = Some(selected.month(-wheel));
            return false;
        }
        if self.editor.is_some() && (msg == WM_KEYDOWN || y > 350.) {
            self.edit(msg, key, x, y, wheel, now);
            return false;
        }
        if msg == WM_KEYDOWN {
            match key {
                27 => return true,
                32 => self.timer.toggle(now),
                37 | 39 => self.chosen = Some(selected.month(if key == 37 { -1 } else { 1 })),
                36 => self.chosen = None,
                _ => {}
            }
        }
        if msg != WM_LBUTTONUP {
            return false;
        }
        if (245.0..381.).contains(&x) && (14.0..46.).contains(&y) {
            self.copied = Some((now, platform::copy_time(self.hwnd, t)));
        } else if (113.0..145.).contains(&y) && (25.0..375.).contains(&x) {
            self.chosen = if x < 77. {
                Some(selected.month(-1))
            } else if x >= 323. {
                Some(selected.month(1))
            } else {
                None
            };
        } else if (174.0..336.).contains(&y) && (25.0..375.).contains(&x) {
            let index = (((y - 174.) / 27.) as i32) * 7 + ((x - 25.) / 50.) as i32;
            let day = index - selected.first().weekday() as i32 + 1;
            if (1..=selected.days()).contains(&day) {
                let target = Date { d: day, ..selected };
                self.chosen = (target != date).then_some(target);
            }
        } else if self.timer.state == State::Idle
            && (280.0..372.).contains(&x)
            && (364.0..400.).contains(&y)
        {
            self.timer.start(Kind::Watch, 0, now);
        } else if (425.0..469.).contains(&y) && (18.0..382.).contains(&x) {
            let pos = x - 18.;
            if pos % 124. < 116. {
                self.action((pos / 124.) as usize, s, now);
            }
        }
        false
    }

    fn action(&mut self, index: usize, s: &Value, now: Instant) {
        let begin = |timer: &mut Timer, kind: Kind| timer.start(kind, kind.minutes(s) * 60, now);
        match self.timer.state {
            State::Idle => match index {
                0 => begin(&mut self.timer, Kind::Focus),
                1 => begin(&mut self.timer, Kind::Rest),
                _ => {
                    self.editor = Some(Editor {
                        minutes: 5,
                        seconds: 0,
                        editing_seconds: false,
                        fresh: true,
                    })
                }
            },
            State::Done => match index {
                0 => self.timer.repeat(now),
                1 => {
                    let next = if self.timer.kind == Kind::Rest {
                        Kind::Focus
                    } else {
                        Kind::Rest
                    };
                    begin(&mut self.timer, next);
                }
                _ => self.timer = Timer::default(),
            },
            _ => match index {
                0 => self.timer.toggle(now),
                1 => self.timer.extend_or_lap(now),
                _ => self.timer = Timer::default(),
            },
        }
    }

    fn edit(&mut self, msg: u32, key: u32, x: f32, y: f32, wheel: i32, now: Instant) {
        let Some(edit) = self.editor.as_mut() else {
            return;
        };
        let mut done = false;
        let mut cancel = false;
        match msg {
            WM_KEYDOWN => match key {
                27 => cancel = true,
                13 => done = true,
                9 | 37 | 39 => edit.select(!edit.editing_seconds),
                38 | 40 => edit.adjust(if key == 38 { 1 } else { -1 }),
                8 | 48..=57 | 96..=105 => edit.digit(key),
                _ => {}
            },
            WM_MOUSEWHEEL => {
                edit.select(x > 200.);
                edit.adjust(wheel);
            }
            WM_LBUTTONUP if (363.0..405.).contains(&y) && (18.0..382.).contains(&x) => {
                edit.select(x >= 200.);
                let relative = if x >= 200. { x - 204. } else { x - 18. };
                if relative < 41. {
                    edit.adjust(-1);
                } else if relative >= 137. {
                    edit.adjust(1);
                }
            }
            WM_LBUTTONUP if (438.0..480.).contains(&y) => {
                done = (204.0..382.).contains(&x);
                cancel = (18.0..196.).contains(&x);
            }
            _ => {}
        }
        if done && edit.seconds() > 0 {
            self.timer.start(Kind::Custom, edit.seconds(), now);
            self.editor = None;
        } else if cancel {
            self.editor = None;
        }
    }
}

fn button(c: &Canvas, x: f32, y: f32, w: f32, h: f32, label: &str, primary: bool) {
    c.fill(x, y, w, h, 12., if primary { c.accent } else { c.card });
    c.center(
        label,
        x,
        y,
        w,
        h,
        13.,
        if primary { c.bg } else { c.fg },
        primary,
    );
}

fn calendar(c: &Canvas, today: Date, selected: Date) {
    c.fill(18., 105., 364., 243., 18., c.card);
    c.center(
        &format!("{} 年 {} 月", selected.y, selected.m),
        77.,
        113.,
        246.,
        32.,
        15.,
        c.fg,
        true,
    );
    c.icon("\u{e76b}", 25., 113., 52., 32., 13., c.sub);
    c.icon("\u{e76c}", 323., 113., 52., 32., 13., c.sub);
    for (i, name) in WEEK.iter().enumerate() {
        c.center(
            name,
            25. + 50. * i as f32,
            146.,
            50.,
            25.,
            12.,
            if i >= 5 { c.accent } else { c.sub },
            false,
        );
    }
    let start = selected.first().weekday();
    for d in 1..=selected.days() {
        let idx = start + d as usize - 1;
        let x = 25. + 50. * (idx % 7) as f32;
        let y = 174. + 27. * (idx / 7) as f32;
        let is_today = today == Date { d, ..selected };
        let active = selected.d == d;
        if active {
            c.fill(x + 8., y + 1., 34., 25., 12.5, c.accent);
        } else if is_today {
            c.border(x + 8., y + 1., 34., 25., 12.5, c.accent, 1., 1.);
        }
        let fg = if active {
            c.bg
        } else if idx % 7 >= 5 || is_today {
            c.accent
        } else {
            c.fg
        };
        c.center(&d.to_string(), x, y, 50., 27., 13., fg, is_today || active);
    }
}

fn timer(c: &Canvas, t: &Timer, s: &Value, date: Date) {
    let now = Instant::now();
    let focus = Kind::Focus.minutes(s);
    let rest = Kind::Rest.minutes(s);
    let watch = t.kind == Kind::Watch;
    let labels = if t.state == State::Idle {
        let (count, secs) = today(s, date.key());
        c.text(
            &format!("今日专注  {count} 次 · {} 分钟", secs / 60),
            22.,
            364.,
            248.,
            36.,
            14.,
            c.fg,
            true,
        );
        button(c, 280., 364., 92., 36., "秒表", false);
        [
            format!("专注 {focus} 分"),
            format!("休息 {rest} 分"),
            "自定义".into(),
        ]
    } else {
        let status = match t.state {
            State::Paused => "已暂停",
            State::Done => "完成",
            _ => "中",
        };
        let mut label = format!("{}{status}", t.kind.label());
        if let Some(lap) = t.lap {
            label.push_str(&format!("  ·  记次 {}", format_seconds(lap.as_secs())));
        }
        c.text(&label, 22., 361., 214., 39., 14., c.fg, true);
        c.center(&t.display(now), 237., 361., 146., 39., 21., c.accent, true);
        c.fill(22., 404., 356., 4., 2., c.line);
        c.fill(22., 404., 356. * t.progress(now), 4., 2., c.accent);
        if t.state == State::Done {
            [
                "再来一轮".into(),
                if t.kind == Kind::Rest {
                    format!("专注 {focus} 分")
                } else {
                    format!("休息 {rest} 分")
                },
                "完成".into(),
            ]
        } else {
            [
                if t.state == State::Paused {
                    "继续"
                } else {
                    "暂停"
                }
                .into(),
                if watch { "记次" } else { "+1 分钟" }.into(),
                "停止".into(),
            ]
        }
    };
    for (i, label) in labels.iter().enumerate() {
        button(c, 18. + 124. * i as f32, 425., 116., 44., label, i == 0);
    }
}

impl Editor {
    fn draw(&self, c: &Canvas) {
        for (i, value) in [
            format!("{} 分", self.minutes),
            format!("{:02} 秒", self.seconds),
        ]
        .iter()
        .enumerate()
        {
            let x = 18. + 186. * i as f32;
            c.fill(x, 363., 178., 42., 12., c.card);
            if self.editing_seconds == (i == 1) {
                c.border(x, 363., 178., 42., 12., c.accent, 1., 1.);
            }
            c.center("−", x, 363., 41., 42., 18., c.accent, true);
            c.center(value, x + 41., 363., 96., 42., 15., c.fg, true);
            c.center("+", x + 137., 363., 41., 42., 18., c.accent, true);
        }
        c.center(
            "滚轮调节 · 1 秒至 720 分钟",
            18.,
            407.,
            364.,
            26.,
            12.,
            c.sub,
            false,
        );
        button(c, 18., 438., 178., 42., "取消", false);
        button(c, 204., 438., 178., 42., "开始", self.seconds() > 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn settings_and_custom_timer_work_without_an_extra_window() {
        let mut clock = Clock::default();
        let mut s = json!({"ShowSeconds":false,"ShowDate":true,"ShowWeekday":true});
        let t = SYSTEMTIME {
            wYear: 2026,
            wMonth: 2,
            wDay: 17,
            wHour: 9,
            wMinute: 3,
            wSecond: 17,
            ..Default::default()
        };
        assert_eq!(clock.label_at(&s, t), "09:03  2月17日  周二");
        let mut click = |x, y| clock.event(WM_LBUTTONUP, WPARAM(0), LPARAM(0), x, y, &mut s);
        click(313., 448.);
        click(40., 382.);
        click(353., 382.);
        click(310., 449.);
        assert_eq!(clock.timer.kind, Kind::Custom);
        assert_eq!(clock.timer.display(Instant::now()), "04:01");
    }
    #[test]
    fn digits_and_duration_bounds() {
        let mut e = Editor {
            minutes: 5,
            seconds: 40,
            editing_seconds: false,
            fresh: true,
        };
        for c in b"720" {
            e.digit(*c as u32);
        }
        assert_eq!(e.seconds(), 43200);
        e.select(true);
        e.adjust(1);
        assert_eq!(e.seconds(), 43200);
        e.select(false);
        e.adjust(-720);
        e.select(true);
        e.adjust(1);
        assert_eq!(e.seconds(), 1);
    }
}
