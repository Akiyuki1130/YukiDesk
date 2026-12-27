//! 时钟与日期、无独立定时线程的倒计时器与真实立体声环境音。状态由主程序持有，面板关闭后继续运行。
mod ambient;
mod calendar;
mod holidays;
mod platform;
mod timer;
mod years;

use crate::draw::{Canvas, mix};
use calendar::{Date, WEEK};
pub use platform::zones;
use serde_json::Value;
use std::time::{Duration, Instant};
use timer::{State, Timer};
use windows::Win32::{
    Foundation::{HWND, LPARAM, SYSTEMTIME, WPARAM},
    System::SystemInformation::GetLocalTime,
    UI::WindowsAndMessaging::{
        WM_CANCELMODE, WM_CAPTURECHANGED, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WM_RBUTTONUP,
    },
};

/// 6 档快捷倒计时（前 5 项为分钟数，第 6 项为自定义倒计时）。
const PRESET_MINUTES: [u64; 5] = [3, 5, 10, 20, 30];
const AMBIENT_BAR_Y: f32 = 514.;
const AMBIENT_SLIDER_X: f32 = 108.;
const AMBIENT_SLIDER_W: f32 = 224.;
const DAY_ANIM_MS: f32 = 190.;
const MONTH_ANIM_MS: f32 = 220.;

#[derive(Clone, Copy)]
struct DayAnim {
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
}

#[derive(Clone, Copy)]
struct MonthAnim {
    from_month: Date,
    dir: f32,
    start: Instant,
}

#[derive(Default)]
pub struct Clock {
    pub hwnd: HWND,
    timer: Timer,
    ambient: ambient::AmbientNoise,
    chosen: Option<Date>,
    copied: Option<(Instant, bool)>,
    editor: Option<Editor>,
    pointer: (f32, f32),
    pressed: bool,
    vol_dragging: bool,
    vol_synced: bool,
    day_anim: Option<DayAnim>,
    month_anim: Option<MonthAnim>,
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

fn cell_origin(month: Date, day: i32) -> (f32, f32) {
    let idx = month.first().weekday() + (day.max(1) as usize - 1);
    (25. + 50. * (idx % 7) as f32, 174. + 27. * (idx / 7) as f32)
}

fn month_order(d: Date) -> i32 {
    d.y * 12 + d.m
}

impl Clock {
    pub fn sync_settings(&mut self, s: &Value) {
        if !self.vol_dragging {
            let pct = s["AmbientVolume"]
                .as_f64()
                .map_or(ambient::DEFAULT_VOLUME, |v| v.clamp(0., 100.).round() as u8);
            self.ambient.set_volume(pct);
            self.vol_synced = true;
        }
    }

    pub fn dragging_volume(&self) -> bool {
        self.vol_dragging
    }

    pub fn cancel_drag(&mut self) {
        self.vol_dragging = false;
        self.pressed = false;
    }

    pub fn on_close(&mut self) {
        self.cancel_drag();
        self.editor = None;
        self.day_anim = None;
        self.month_anim = None;
    }

    pub fn animating(&self) -> bool {
        self.day_anim
            .is_some_and(|a| a.start.elapsed().as_secs_f32() * 1000. < DAY_ANIM_MS)
            || self
                .month_anim
                .is_some_and(|a| a.start.elapsed().as_secs_f32() * 1000. < MONTH_ANIM_MS)
    }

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
            State::Done => result.push_str("  倒计时结束"),
            State::Paused => {
                result.push_str(&format!("  暂停 {}", timer.display(Instant::now())));
            }
            State::Running(_) => {
                result.push_str(&format!("  {}", timer.display(Instant::now())));
            }
        }
        result
    }

    pub fn toggle_focus(&mut self, _s: &Value) {
        let now = Instant::now();
        match self.timer.state {
            State::Idle | State::Done => self.timer.start(20 * 60, now),
            _ => self.timer.toggle(now),
        }
    }

    pub fn tick(&mut self, s: &mut Value) -> bool {
        self.timer
            .tick(Instant::now(), Date::from(local()).key(), s)
    }

    /// 面板按需重绘签名：仅在本地秒数变化、复制提示、环境音、倒计时或日历动画进行时变更。
    pub fn panel_signature(&self) -> u64 {
        let t = local();
        let copy_active = self
            .copied
            .is_some_and(|(at, _)| at.elapsed() < Duration::from_millis(1500));
        let timer_sec = if self.timer.state == State::Idle {
            0u64
        } else {
            (self.timer.progress(Instant::now()) * 1000.) as u64
        };
        let state_bits = match self.timer.state {
            State::Idle => 0u64,
            State::Running(_) => 1,
            State::Paused => 2,
            State::Done => 3,
        };
        let amb_bits = ((self.ambient.volume() as u64) << 5)
            | (u64::from(self.ambient.playing()) << 4)
            | ((self.ambient.kind_index() as u64 & 3) << 2)
            | state_bits;
        ((t.wYear as u64) << 40)
            ^ ((t.wMonth as u64) << 36)
            ^ ((t.wDay as u64) << 31)
            ^ ((t.wHour as u64) << 26)
            ^ ((t.wMinute as u64) << 20)
            ^ ((t.wSecond as u64) << 14)
            ^ (u64::from(copy_active) << 13)
            ^ (timer_sec & 0x1fff)
            ^ amb_bits.rotate_left(49)
    }

    fn select_date(&mut self, prev: Date, target: Date, today: Date, s: &Value, now: Instant) {
        let animated = s["AnimationDurationMs"].as_f64().unwrap_or(180.) > 0.;
        if prev != target && animated {
            let pm = month_order(prev);
            let tm = month_order(target);
            if pm != tm {
                self.day_anim = None;
                self.month_anim = Some(MonthAnim {
                    from_month: prev,
                    dir: if tm > pm { 1. } else { -1. },
                    start: now,
                });
            } else {
                self.month_anim = None;
                let from = self
                    .day_anim
                    .and_then(|a| {
                        let t = (now.duration_since(a.start).as_secs_f32() * 1000. / DAY_ANIM_MS)
                            .clamp(0., 1.);
                        if t < 1. {
                            let e = 1. - (1. - t).powi(3);
                            Some((
                                a.from.0 + (a.to.0 - a.from.0) * e,
                                a.from.1 + (a.to.1 - a.from.1) * e,
                            ))
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| cell_origin(prev, prev.d));
                self.day_anim = Some(DayAnim {
                    from,
                    to: cell_origin(target, target.d),
                    start: now,
                });
            }
        } else if prev == target {
            self.day_anim = None;
            self.month_anim = None;
        }
        self.chosen = (target != today).then_some(target);
    }

    pub fn draw(&mut self, c: &Canvas, s: &Value) {
        if !self.vol_synced {
            self.sync_settings(s);
        }
        let now_inst = Instant::now();
        if self
            .day_anim
            .is_some_and(|a| now_inst.duration_since(a.start).as_secs_f32() * 1000. >= DAY_ANIM_MS)
        {
            self.day_anim = None;
        }
        if self.month_anim.is_some_and(|a| {
            now_inst.duration_since(a.start).as_secs_f32() * 1000. >= MONTH_ANIM_MS
        }) {
            self.month_anim = None;
        }
        let now = local();
        let date = Date::from(now);
        let selected = self.chosen.unwrap_or(date);
        c.text_num(&time(now, true), 22., 8., 208., 42., 28., c.fg, true);
        let label = match self
            .copied
            .filter(|(t, _)| t.elapsed() < Duration::from_millis(1500))
        {
            Some((_, true)) => "已复制",
            Some((_, false)) => "复制失败",
            _ => "复制日期时间",
        };
        button(
            c,
            245.,
            14.,
            136.,
            32.,
            label,
            false,
            self.pointer,
            self.pressed,
        );
        c.text(&selected.caption(), 22., 49., 357., 25., 13., c.fg, false);
        let zone = s["SecondTimeZoneId"].as_str().unwrap_or("");
        let info = platform::secondary(zone).unwrap_or_else(|| {
            if selected == date {
                if s["ShowClockHolidays"] != false
                    && let Some((hname, days)) =
                        holidays::next_holiday(date.y, date.m as u32, date.d as u32)
                {
                    if days == 0 {
                        format!("{hname}假期中 · 点击日期查看农历与节气")
                    } else {
                        format!("距{hname}还有 {days} 天 · 点击日期查看农历")
                    }
                } else {
                    "选择日期查看农历与节气".into()
                }
            } else {
                "点击月份回到今天".into()
            }
        });
        c.text(&info, 22., 74., 357., 22., 12., c.sub, false);
        calendar(
            c,
            date,
            selected,
            self.pointer,
            s["ShowClockHolidays"] != false,
            self.day_anim,
            self.month_anim,
            now_inst,
        );
        // 日历与倒计时区域柔和分割线
        c.tint(22., 348., 356., 1., 0., c.fg, 0.08);
        if let Some(edit) = &self.editor {
            edit.draw(c, self.pointer, self.pressed);
        } else {
            countdown_section(
                c,
                &self.timer,
                self.pointer,
                self.pressed,
                self.ambient.playing(),
                self.ambient.kind_name(),
            );
        }
        draw_ambient_bar(
            c,
            self.pointer,
            self.ambient.playing(),
            self.ambient.kind_name(),
            self.ambient.volume(),
            self.vol_dragging,
        );
    }

    fn hit_ambient_toggle(&self, x: f32, y: f32) -> bool {
        if self.editor.is_some() {
            return false;
        }
        (self.timer.state == State::Idle && (304.0..380.).contains(&x) && (358.0..390.).contains(&y))
            || (self.timer.state != State::Idle
                && (162.0..230.).contains(&x)
                && (358.0..390.).contains(&y))
    }

    fn volume_from_x(x: f32) -> u8 {
        (((x - AMBIENT_SLIDER_X) / AMBIENT_SLIDER_W).clamp(0., 1.) * 100.).round() as u8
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
        if !self.vol_synced {
            self.sync_settings(s);
        }
        if matches!(msg, WM_CANCELMODE | WM_CAPTURECHANGED) {
            if self.vol_dragging {
                self.vol_dragging = false;
                s["AmbientVolume"] = (self.ambient.volume() as i32).into();
            }
            self.pressed = false;
            return false;
        }
        if msg == WM_MOUSEMOVE {
            self.pointer = (x, y);
            if self.vol_dragging {
                self.ambient.set_volume(Self::volume_from_x(x));
            }
            return false;
        }
        if matches!(msg, WM_CANCELMODE | WM_CAPTURECHANGED) {
            if self.vol_dragging {
                self.vol_dragging = false;
                s["AmbientVolume"] = (self.ambient.volume() as i32).into();
            }
            self.pressed = false;
            return false;
        }
        if msg == WM_LBUTTONDOWN {
            self.pointer = (x, y);
            self.pressed = true;
            if (AMBIENT_BAR_Y..=AMBIENT_BAR_Y + 32.).contains(&y)
                && (AMBIENT_SLIDER_X - 8. ..=AMBIENT_SLIDER_X + AMBIENT_SLIDER_W + 8.).contains(&x)
            {
                self.vol_dragging = true;
                self.ambient.set_volume(Self::volume_from_x(x));
            }
            return false;
        }
        if msg == WM_LBUTTONUP {
            self.pointer = (x, y);
            self.pressed = false;
            if self.vol_dragging {
                self.vol_dragging = false;
                let pct = Self::volume_from_x(x);
                self.ambient.set_volume(pct);
                s["AmbientVolume"] = (pct as i32).into();
                return false;
            }
        }
        let now = Instant::now();
        let t = local();
        let date = Date::from(t);
        let selected = self.chosen.unwrap_or(date);
        let key = w.0 as u32;
        let wheel = if (w.0 >> 16) as i16 > 0 { 1 } else { -1 };
        if msg == WM_MOUSEWHEEL {
            if (AMBIENT_BAR_Y - 4. ..=AMBIENT_BAR_Y + 36.).contains(&y)
                || self.hit_ambient_toggle(x, y)
            {
                let cur = self.ambient.volume() as i32;
                let next = (cur + wheel * 2).clamp(0, 100) as u8;
                self.ambient.set_volume(next);
                s["AmbientVolume"] = (next as i32).into();
                return false;
            }
            if (105.0..350.).contains(&y) {
                let target = selected.month(-wheel);
                self.select_date(selected, target, date, s, now);
                return false;
            }
        }
        if self.editor.is_some()
            && (msg == WM_KEYDOWN || (355.0..AMBIENT_BAR_Y - 4.).contains(&y))
        {
            self.edit(msg, key, x, y, wheel, now);
            return false;
        }
        if msg == WM_KEYDOWN {
            match key {
                27 => return true,
                32 => self.timer.toggle(now),
                37 | 39 => {
                    let target = selected.month(if key == 37 { -1 } else { 1 });
                    self.select_date(selected, target, date, s, now);
                }
                36 => self.select_date(selected, date, date, s, now),
                _ => {}
            }
        }
        if msg == WM_RBUTTONUP {
            let hit_bar_mode = (AMBIENT_BAR_Y..=AMBIENT_BAR_Y + 32.).contains(&y)
                && (18.0..AMBIENT_SLIDER_X - 8.).contains(&x);
            if self.hit_ambient_toggle(x, y) || hit_bar_mode {
                self.ambient.cycle_kind();
            }
            return false;
        }
        if msg != WM_LBUTTONUP {
            return false;
        }
        if (245.0..381.).contains(&x) && (14.0..46.).contains(&y) {
            self.copied = Some((now, platform::copy_time(self.hwnd, t)));
        } else if (113.0..145.).contains(&y) && (25.0..375.).contains(&x) {
            let target = if x < 77. {
                selected.month(-1)
            } else if x >= 323. {
                selected.month(1)
            } else {
                date
            };
            self.select_date(selected, target, date, s, now);
        } else if (174.0..336.).contains(&y) && (25.0..375.).contains(&x) {
            let index = (((y - 174.) / 27.) as i32) * 7 + ((x - 25.) / 50.) as i32;
            let day = index - selected.first().weekday() as i32 + 1;
            if (1..=selected.days()).contains(&day) {
                let target = Date { d: day, ..selected };
                self.select_date(selected, target, date, s, now);
            }
        } else if self.hit_ambient_toggle(x, y) {
            self.ambient.toggle();
        } else if (AMBIENT_BAR_Y..=AMBIENT_BAR_Y + 32.).contains(&y)
            && (18.0..AMBIENT_SLIDER_X - 8.).contains(&x)
        {
            self.ambient.cycle_kind();
        } else if self.timer.state == State::Idle {
            // 2 行 × 3 列倒计时快捷按钮：3分 / 5分 / 10分 / 20分 / 30分 / 自定义
            let row = if (404.0..446.).contains(&y) {
                Some(0usize)
            } else if (454.0..496.).contains(&y) {
                Some(1usize)
            } else {
                None
            };
            if let Some(r) = row
                && (18.0..382.).contains(&x)
            {
                let pos = x - 18.;
                if pos % 124. < 116. {
                    let col = (pos / 124.) as usize;
                    let idx = r * 3 + col;
                    if idx < PRESET_MINUTES.len() {
                        self.timer.start(PRESET_MINUTES[idx] * 60, now);
                    } else if idx == PRESET_MINUTES.len() {
                        self.editor = Some(Editor {
                            minutes: 5,
                            seconds: 0,
                            editing_seconds: false,
                            fresh: true,
                        });
                    }
                }
            }
        } else if (428.0..472.).contains(&y) && (18.0..382.).contains(&x) {
            match self.timer.state {
                State::Done => {
                    if x < 196. {
                        self.timer.repeat(now);
                    } else if x >= 204. {
                        self.timer = Timer::default();
                    }
                }
                State::Running(_) | State::Paused => {
                    let pos = x - 18.;
                    if pos % 124. < 116. {
                        match (pos / 124.) as usize {
                            0 => self.timer.toggle(now),
                            1 => self.timer.extend(now),
                            _ => self.timer = Timer::default(),
                        }
                    }
                }
                State::Idle => {}
            }
        }
        false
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
            WM_MOUSEWHEEL if (374.0..438.).contains(&y) => {
                edit.select(x >= 200.);
                edit.adjust(wheel);
            }
            WM_LBUTTONUP if (384.0..426.).contains(&y) => {
                if (18.0..196.).contains(&x) {
                    edit.select(false);
                    if x < 59. {
                        edit.adjust(-1);
                    } else if x >= 155. {
                        edit.adjust(1);
                    }
                } else if (204.0..382.).contains(&x) {
                    edit.select(true);
                    if x < 245. {
                        edit.adjust(-1);
                    } else if x >= 341. {
                        edit.adjust(1);
                    }
                }
            }
            WM_LBUTTONUP if (458.0..500.).contains(&y) => {
                if (18.0..196.).contains(&x) {
                    cancel = true;
                } else if (204.0..382.).contains(&x) {
                    done = true;
                }
            }
            _ => {}
        }
        if done && edit.seconds() > 0 {
            let secs = edit.seconds();
            self.timer.start(secs, now);
            self.editor = None;
        } else if cancel {
            self.editor = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn button(
    c: &Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text: &str,
    accent: bool,
    pointer: (f32, f32),
    pressed: bool,
) {
    let hover = (x..x + w).contains(&pointer.0) && (y..y + h).contains(&pointer.1);
    let fill = if accent {
        mix(
            c.accent,
            if pressed { c.bg } else { c.fg },
            if hover { 0.14 } else { 0. },
        )
    } else if hover {
        mix(c.card, c.fg, if pressed { 0.08 } else { 0.14 })
    } else {
        c.card
    };
    c.fill(x, y, w, h, 12., fill);
    c.center(
        text,
        x,
        y,
        w,
        h,
        13.,
        if accent { c.bg } else { c.fg },
        accent,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_month_grid(
    c: &Canvas,
    today: Date,
    month_date: Date,
    selected: Option<Date>,
    pointer: (f32, f32),
    show_holidays: bool,
    dx: f32,
    alpha: f32,
    day_anim_pill: Option<(f32, f32, f32)>,
) {
    if alpha <= 0.01 {
        return;
    }
    let start = month_date.first().weekday();
    // 若正在进行日期选中滑动动画，先绘制平滑移动的高亮胶囊
    if let Some((px, py, scale)) = day_anim_pill {
        let pw = 34. * scale;
        let ph = 25. * scale;
        let ox = px + 8. + (34. - pw) * 0.5 + dx;
        let oy = py + 1. + (25. - ph) * 0.5;
        c.tint(ox, oy, pw, ph, ph * 0.5, c.accent, alpha);
    }
    for d in 1..=month_date.days() {
        let idx = start + d as usize - 1;
        let x = 25. + 50. * (idx % 7) as f32 + dx;
        let y = 174. + 27. * (idx / 7) as f32;
        let is_today = today == Date { d, ..month_date };
        let active = selected.is_some_and(|sel| sel == Date { d, ..month_date });
        let cell_hover = alpha > 0.9
            && (x..x + 50.).contains(&pointer.0)
            && (y..y + 27.).contains(&pointer.1);
        if active && day_anim_pill.is_none() {
            c.tint(x + 8., y + 1., 34., 25., 12.5, c.accent, alpha);
        } else if cell_hover && !active {
            c.tint(x + 8., y + 1., 34., 25., 12.5, c.fg, 0.13 * alpha);
        } else if is_today && (!active || day_anim_pill.is_some()) {
            c.border(x + 8., y + 1., 34., 25., 12.5, c.accent, alpha, 1.);
        }
        let fg = if active {
            c.bg
        } else if idx % 7 >= 5 || is_today {
            c.accent
        } else {
            c.fg
        };
        c.center_alpha(
            &d.to_string(),
            x,
            y,
            50.,
            27.,
            13.,
            fg,
            is_today || active,
            alpha,
        );
        if show_holidays
            && let Some(mark) = holidays::mark(month_date.y, month_date.m as u32, d as u32)
        {
            let (tag, col) = match mark {
                holidays::DayMark::Rest => ("休", 0x34d399),
                holidays::DayMark::Work => ("班", 0xf87171),
            };
            c.center_alpha(
                tag,
                x + 33.,
                y + 1.,
                16.,
                12.,
                8.5,
                if active { c.bg } else { col },
                true,
                alpha,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn calendar(
    c: &Canvas,
    today: Date,
    selected: Date,
    pointer: (f32, f32),
    show_holidays: bool,
    day_anim: Option<DayAnim>,
    month_anim: Option<MonthAnim>,
    now: Instant,
) {
    let header_hover = (113.0..145.).contains(&pointer.1);
    let prev_hover = header_hover && (25.0..77.).contains(&pointer.0);
    let mid_hover = header_hover && (77.0..323.).contains(&pointer.0);
    let next_hover = header_hover && (323.0..375.).contains(&pointer.0);
    if prev_hover {
        c.tint(25., 113., 52., 32., 10., c.fg, 0.13);
    } else if mid_hover {
        c.tint(89., 113., 222., 32., 10., c.fg, 0.10);
    } else if next_hover {
        c.tint(323., 113., 52., 32., 10., c.fg, 0.13);
    }
    c.center(
        &format!("{} 年 {} 月", selected.y, selected.m),
        89.,
        113.,
        222.,
        32.,
        15.,
        c.fg,
        true,
    );
    c.icon(
        "\u{e76b}",
        25.,
        113.,
        52.,
        32.,
        13.,
        if prev_hover { c.fg } else { c.sub },
    );
    c.icon(
        "\u{e76c}",
        323.,
        113.,
        52.,
        32.,
        13.,
        if next_hover { c.fg } else { c.sub },
    );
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
    c.clip(18., 172., 364., 168.);
    if let Some(ma) = month_anim {
        let t = (now.duration_since(ma.start).as_secs_f32() * 1000. / MONTH_ANIM_MS).clamp(0., 1.);
        let ease = 1. - (1. - t).powi(3);
        let travel = 76.;
        // 旧月滑出淡出，新月滑入淡入
        draw_month_grid(
            c,
            today,
            ma.from_month,
            Some(ma.from_month),
            (-100., -100.),
            show_holidays,
            -ma.dir * travel * ease,
            (1. - ease).powf(1.2),
            None,
        );
        draw_month_grid(
            c,
            today,
            selected,
            Some(selected),
            pointer,
            show_holidays,
            ma.dir * travel * (1. - ease),
            ease,
            None,
        );
    } else {
        let day_pill = day_anim.map(|da| {
            let t =
                (now.duration_since(da.start).as_secs_f32() * 1000. / DAY_ANIM_MS).clamp(0., 1.);
            // 轻微平滑过冲感曲线：选中高亮圆丸在日期格间丝滑滑行并微微呼吸弹起
            let ease = 1. - (1. - t).powi(3);
            let ix = da.from.0 + (da.to.0 - da.from.0) * ease;
            let iy = da.from.1 + (da.to.1 - da.from.1) * ease;
            let pulse = 1.0 - 0.10 * (t * std::f32::consts::PI).sin();
            (ix, iy, pulse)
        });
        draw_month_grid(
            c,
            today,
            selected,
            Some(selected),
            pointer,
            show_holidays,
            0.,
            1.,
            day_pill,
        );
    }
    c.unclip();
}

#[allow(clippy::too_many_arguments)]
fn countdown_section(
    c: &Canvas,
    t: &Timer,
    pointer: (f32, f32),
    pressed: bool,
    ambient_on: bool,
    ambient_name: &str,
) {
    let now = Instant::now();
    let ambient_label = if ambient_on {
        format!("{ambient_name}中")
    } else {
        ambient_name.to_owned()
    };
    if t.state == State::Idle {
        c.text("倒计时", 22., 358., 220., 32., 14., c.fg, true);
        button(
            c,
            304.,
            358.,
            76.,
            32.,
            &ambient_label,
            ambient_on,
            pointer,
            pressed,
        );
        let presets = ["3 分", "5 分", "10 分", "20 分", "30 分", "自定义"];
        for (i, label) in presets.iter().enumerate() {
            let row = i / 3;
            let col = i % 3;
            button(
                c,
                18. + 124. * col as f32,
                404. + 50. * row as f32,
                116.,
                42.,
                label,
                false,
                pointer,
                pressed,
            );
        }
    } else {
        let status = match t.state {
            State::Paused => "已暂停",
            State::Done => "倒计时完成",
            _ => "倒计时中",
        };
        c.text(status, 22., 358., 136., 32., 14., c.fg, true);
        button(
            c,
            162.,
            358.,
            68.,
            32.,
            &ambient_label,
            ambient_on,
            pointer,
            pressed,
        );
        c.center_num(&t.display(now), 236., 354., 146., 40., 22., c.accent, true);
        c.fill(22., 400., 356., 4., 2., c.line);
        c.fill(22., 400., 356. * t.progress(now), 4., 2., c.accent);
        if t.state == State::Done {
            button(c, 18., 428., 178., 44., "再来一轮", true, pointer, pressed);
            button(c, 204., 428., 178., 44., "完成", false, pointer, pressed);
        } else {
            let labels = [
                if t.state == State::Paused {
                    "继续"
                } else {
                    "暂停"
                },
                "+1 分钟",
                "停止",
            ];
            for (i, label) in labels.iter().enumerate() {
                button(
                    c,
                    18. + 124. * i as f32,
                    428.,
                    116.,
                    44.,
                    label,
                    i == 0,
                    pointer,
                    pressed,
                );
            }
        }
    }
}

fn draw_ambient_bar(
    c: &Canvas,
    pointer: (f32, f32),
    ambient_on: bool,
    ambient_name: &str,
    ambient_vol: u8,
    vol_dragging: bool,
) {
    let chip_hover = (18.0..AMBIENT_SLIDER_X - 8.).contains(&pointer.0)
        && (AMBIENT_BAR_Y..=AMBIENT_BAR_Y + 30.).contains(&pointer.1);
    if chip_hover {
        c.tint(18., AMBIENT_BAR_Y + 2., 82., 26., 10., c.fg, 0.10);
    }
    let glyph = if ambient_vol == 0 {
        "\u{e74f}"
    } else if ambient_vol < 35 {
        "\u{e993}"
    } else if ambient_vol < 70 {
        "\u{e994}"
    } else {
        "\u{e995}"
    };
    let active_col = if ambient_on { c.accent } else { c.sub };
    c.icon(glyph, 22., AMBIENT_BAR_Y + 4., 20., 22., 13., active_col);
    c.text(
        &format!("{ambient_name} ▾"),
        44.,
        AMBIENT_BAR_Y + 4.,
        56.,
        22.,
        11.5,
        if chip_hover || ambient_on {
            c.fg
        } else {
            c.sub
        },
        ambient_on,
    );
    let track_y = AMBIENT_BAR_Y + 13.;
    let frac = (ambient_vol.min(100) as f32) / 100.0;
    let slider_hover = vol_dragging
        || ((AMBIENT_SLIDER_X - 8. ..=AMBIENT_SLIDER_X + AMBIENT_SLIDER_W + 8.)
            .contains(&pointer.0)
            && (AMBIENT_BAR_Y..=AMBIENT_BAR_Y + 30.).contains(&pointer.1));
    c.fill(AMBIENT_SLIDER_X, track_y, AMBIENT_SLIDER_W, 4., 2., c.line);
    if frac > 0.005 {
        c.fill(
            AMBIENT_SLIDER_X,
            track_y,
            (AMBIENT_SLIDER_W * frac).max(4.),
            4.,
            2.,
            if ambient_on || slider_hover {
                c.accent
            } else {
                mix(c.accent, c.sub, 0.45)
            },
        );
    }
    let kx = AMBIENT_SLIDER_X + AMBIENT_SLIDER_W * frac;
    let kr = if vol_dragging {
        7.0
    } else if slider_hover {
        6.2
    } else {
        5.2
    };
    if slider_hover {
        c.tint(
            kx - kr - 3.,
            track_y + 2. - kr - 3.,
            (kr + 3.) * 2.,
            (kr + 3.) * 2.,
            kr + 3.,
            c.accent,
            0.22,
        );
    }
    c.fill(
        kx - kr,
        track_y + 2. - kr,
        kr * 2.,
        kr * 2.,
        kr,
        if ambient_on || slider_hover {
            c.accent
        } else {
            c.fg
        },
    );
    c.center_num(
        &format!("{ambient_vol}%"),
        AMBIENT_SLIDER_X + AMBIENT_SLIDER_W + 6.,
        AMBIENT_BAR_Y + 4.,
        44.,
        22.,
        11.5,
        if vol_dragging || ambient_on {
            c.fg
        } else {
            c.sub
        },
        vol_dragging,
    );
}

impl Editor {
    fn draw(&self, c: &Canvas, pointer: (f32, f32), pressed: bool) {
        c.text("自定义倒计时", 22., 358., 220., 24., 13.5, c.fg, true);
        for (i, value) in [
            format!("{} 分", self.minutes),
            format!("{:02} 秒", self.seconds),
        ]
        .iter()
        .enumerate()
        {
            let x = 18. + 186. * i as f32;
            c.fill(x, 384., 178., 42., 12., c.card);
            if self.editing_seconds == (i == 1) {
                c.border(x, 384., 178., 42., 12., c.accent, 1., 1.);
            }
            c.center("−", x, 384., 41., 42., 18., c.accent, true);
            c.center_num(value, x + 41., 384., 96., 42., 15., c.fg, true);
            c.center("+", x + 137., 384., 41., 42., 18., c.accent, true);
        }
        c.center(
            "滚轮调节 · 1 秒至 720 分钟",
            18.,
            430.,
            364.,
            24.,
            12.,
            c.sub,
            false,
        );
        button(c, 18., 458., 178., 42., "取消", false, pointer, pressed);
        button(
            c,
            204.,
            458.,
            178.,
            42.,
            "开始",
            self.seconds() > 0,
            pointer,
            pressed,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_and_custom_timer_work_without_an_extra_window() {
        let mut clock = Clock::default();
        let mut s = json!({"ShowSeconds":false,"ShowDate":true,"ShowWeekday":true,"AnimationDurationMs":180});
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
        // 点击“自定义”按钮（第 2 行第 3 列）
        click(313., 474.);
        // 分钟 -1 -> 4 分，秒 +1 -> 01 秒，点击“开始”
        click(40., 405.);
        click(353., 405.);
        click(310., 478.);
        assert_eq!(clock.timer.display(Instant::now()), "04:01");
        assert!(clock.label_at(&s, t).ends_with("04:01"));
    }

    #[test]
    fn quick_countdown_presets_and_calendar_animations_work() {
        let mut clock = Clock::default();
        let mut s = json!({"AnimationDurationMs":180});
        // 点击第一行第 1 格（3 分）
        clock.event(WM_LBUTTONUP, WPARAM(0), LPARAM(0), 60., 420., &mut s);
        assert_eq!(clock.timer.display(Instant::now()), "03:00");
        // 点击下个月按钮，应触发翻月动画
        clock.event(WM_LBUTTONUP, WPARAM(0), LPARAM(0), 350., 128., &mut s);
        assert!(clock.animating());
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
