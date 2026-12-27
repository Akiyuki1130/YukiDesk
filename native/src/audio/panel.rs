use super::{Audio, Snapshot, media::source_title};
use crate::draw::Canvas;
use serde_json::Value;
use std::time::Instant;
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Music,
    Volume,
}

#[derive(Clone, Copy)]
enum Drag {
    Seek(u64, f64),
    Master,
    App(u32),
}

#[derive(Clone, Copy)]
struct Rect(f32, f32, f32, f32);

impl Rect {
    fn contains(self, (x, y): (f32, f32)) -> bool {
        x >= self.0 && x < self.0 + self.2 && y >= self.1 && y < self.1 + self.3
    }
    fn fraction(self, x: f32) -> f32 {
        ((x - self.0) / self.2).clamp(0., 1.)
    }
}

const SEEK: Rect = Rect(34., 163., 332., 32.);
const OUTPUT: Rect = Rect(39., 100., 261., 30.);
const DEVICE: Rect = Rect(29., 58., 286., 39.);
const SOURCE: Rect = Rect(20., 319., 360., 50.);
const MUTE: Rect = Rect(323., 59., 41., 41.);
const PLAY: Rect = Rect(171., 232., 58., 58.);
const PREV: Rect = Rect(93., 237., 48., 48.);
const NEXT: Rect = Rect(259., 237., 48., 48.);
const REWIND: Rect = Rect(22., 239., 46., 44.);
const FORWARD: Rect = Rect(332., 239., 46., 44.);
const BACK: Rect = Rect(313., 14., 32., 32.);
const MORE: Rect = Rect(351., 14., 32., 32.);
const MIC_BTN: Rect = Rect(216., 14., 76., 30.);
const APP_UP: Rect = Rect(313., 149., 32., 32.);
const APP_DOWN: Rect = Rect(351., 149., 32., 32.);

fn app_slider(i: usize) -> Rect {
    Rect(169., 194. + i as f32 * 45., 112., 32.)
}
fn app_mute(i: usize) -> Rect {
    Rect(336., 194. + i as f32 * 45., 32., 32.)
}
fn source_row(i: usize) -> Rect {
    Rect(20., 59. + i as f32 * 45., 360., 41.)
}
const RETURN_TO_MUSIC: Rect = Rect(20., 335., 360., 38.);

fn clock(seconds: f64) -> String {
    let t = seconds.max(0.) as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |k: u32| {
        ((((a >> k) & 255) as f32 * (1. - t) + ((b >> k) & 255) as f32 * t).round() as u32) << k
    };
    channel(16) | channel(8) | channel(0)
}

fn contrast(c: u32) -> u32 {
    if ((c >> 16) & 255) * 299 + ((c >> 8) & 255) * 587 + (c & 255) * 114 > 151000 {
        0x201c1a
    } else {
        0xffffff
    }
}

fn slider(c: &Canvas, r: Rect, fraction: f32, color: u32, grab: bool, enabled: bool) {
    let Rect(x, y, w, h) = r;
    let cy = y + h * 0.5;
    let bar = w * fraction.clamp(0., 1.);
    c.fill(x, cy - 2.5, w, 5., 2.5, c.line);
    if bar > 0. {
        c.fill(x, cy - 2.5, bar, 5., 2.5, color);
    }
    if enabled {
        let radius = if grab { 8. } else { 6. };
        c.fill(
            x + bar - radius,
            cy - radius,
            radius * 2.,
            radius * 2.,
            radius,
            color,
        );
        c.fill(x + bar - 2., cy - 2., 4., 4., 2., contrast(color));
    }
}

pub struct Panel {
    kind: Kind,
    pointer: (f32, f32),
    drag: Option<Drag>,
    offset: usize,
    source_list: bool,
    device_list: bool,
    preferred: String,
    track: u64,
    since: Instant,
    cover_glow: (u64, u32),
}

impl Panel {
    pub fn new(id: &str) -> Self {
        let kind = match id {
            "volume" => Kind::Volume,
            _ => Kind::Music,
        };
        Self {
            kind,
            pointer: (-1., -1.),
            drag: None,
            offset: 0,
            source_list: false,
            device_list: false,
            preferred: String::new(),
            track: 0,
            since: Instant::now(),
            cover_glow: (0, 0),
        }
    }

    pub fn animating(&self) -> bool {
        self.kind == Kind::Music && self.since.elapsed() < std::time::Duration::from_millis(260)
    }

    fn icon(&self, c: &Canvas, rect: Rect, glyph: &str, size: f32, emphasis: bool) {
        let Rect(x, y, w, h) = rect;
        let active = rect.contains(self.pointer);
        let color = if emphasis { c.accent } else { c.card };
        c.fill(
            x,
            y,
            w,
            h,
            w.min(h) * 0.5,
            if active { mix(color, c.fg, 0.1) } else { color },
        );
        c.icon(
            glyph,
            x,
            y,
            w,
            h,
            size,
            if emphasis {
                contrast(color)
            } else if active {
                c.accent
            } else {
                c.fg
            },
        );
    }

    fn button(&self, c: &Canvas, rect: Rect, text: &str, enabled: bool) {
        let Rect(x, y, w, h) = rect;
        let active = rect.contains(self.pointer);
        let bg = if enabled {
            mix(c.card, c.accent, 0.21)
        } else if active {
            mix(c.card, c.fg, 0.06)
        } else {
            c.card
        };
        c.fill(x, y, w, h, 15., bg);
        c.center(
            text,
            x,
            y,
            w,
            h,
            14.,
            if enabled || active { c.accent } else { c.fg },
            enabled,
        );
    }

    pub fn draw(&mut self, c: &Canvas, _a: &Audio, s: &Snapshot) {
        match self.kind {
            Kind::Music if self.source_list => self.draw_sources(c, s),
            Kind::Music => self.draw_music(c, s),
            Kind::Volume if self.device_list => self.draw_devices(c, s),
            Kind::Volume => self.draw_volume(c, s),
        }
    }

    fn draw_devices(&mut self, c: &Canvas, s: &Snapshot) {
        c.text("切换输出设备", 21., 12., 210., 38., 19., c.fg, true);
        if self.offset > 0 {
            self.icon(c, BACK, "\u{e70e}", 12., false)
        }
        if self.offset + 6 < s.devices.len() {
            self.icon(c, MORE, "\u{e70d}", 12., false)
        }
        self.offset = self.offset.min(s.devices.len().saturating_sub(6));
        if s.devices.is_empty() {
            c.center("正在检测活跃播放设备…", 20., 140., 360., 36., 14., c.sub, false);
        }
        for (i, dev) in s.devices.iter().skip(self.offset).take(6).enumerate() {
            let r = source_row(i);
            let y = r.1;
            let active = dev.is_default || r.contains(self.pointer);
            c.fill(
                20.,
                y,
                360.,
                41.,
                12.,
                if active {
                    mix(c.card, c.accent, 0.14)
                } else {
                    c.card
                },
            );
            c.text(&dev.name, 38., y, 290., 41., 13.5, c.fg, dev.is_default);
            if dev.is_default {
                c.icon("\u{e73e}", 336., y, 28., 41., 14., c.accent);
            }
        }
        self.button(c, RETURN_TO_MUSIC, "返回音量面板", false);
    }

    fn draw_music(&mut self, c: &Canvas, s: &Snapshot) {
        if self.track != s.track {
            self.track = s.track;
            self.since = Instant::now();
            self.drag = None;
        }
        let transition = (1. - self.since.elapsed().as_secs_f32() / 0.24)
            .clamp(0., 1.)
            .powi(3);
        let source = source_title(&s.source);
        let title = if !s.title.is_empty() {
            &s.title
        } else if s.has_session {
            "正在读取曲目"
        } else {
            "暂无音乐"
        };
        let subtitle = if !s.artist.is_empty() {
            &s.artist
        } else if s.has_session {
            &source
        } else {
            "打开播放器后在这里控制"
        };
        // 根据专辑封面主色绘制顶部柔和径向氛围光晕
        if let Some(cover) = &s.cover {
            if self.cover_glow.0 != cover.id {
                self.cover_glow = (
                    cover.id,
                    crate::draw::dominant_color(&cover.bgra, cover.width, cover.height),
                );
            }
            c.fill_radial_gradient(
                0.,
                0.,
                c.w,
                210.,
                19.,
                (96., 86.),
                (230., 165.),
                &[(0., self.cover_glow.1, 0.22), (1., self.cover_glow.1, 0.)],
            );
        }
        c.fill(20., 20., 360., 132., 20., c.card);
        c.border(20.5, 20.5, 359., 131., 19.5, c.fg, 0.08, 1.);
        c.fill(34., 34., 104., 104., 14., mix(c.card, c.accent, 0.15));
        if let Some(cover) = &s.cover {
            let scale = 104. / cover.width.max(cover.height) as f32;
            let (w, h) = (cover.width as f32 * scale, cover.height as f32 * scale);
            let cx = 86. - w * 0.5;
            let cy = 86. - h * 0.5;
            let clipped = c.push_rounded_clip(cx, cy, w, h, 12.);
            c.image_cached(
                cover.id,
                &cover.bgra,
                cover.width,
                cover.height,
                cx,
                cy,
                w,
                h,
            );
            if clipped {
                c.pop_rounded_clip();
            }
            c.border(cx + 0.5, cy + 0.5, w - 1., h - 1., 11.5, c.fg, 0.14, 1.);
        } else {
            c.icon("\u{e8d6}", 34., 34., 104., 104., 38., c.accent)
        }
        let label = if s.playing {
            "正在播放"
        } else if s.has_session {
            "已暂停"
        } else {
            "音乐"
        };
        c.text(label, 155., 36., 200., 22., 12., c.accent, true);
        c.text(
            title,
            155.,
            62. + 10. * transition,
            204.,
            36.,
            19.,
            mix(c.fg, c.card, transition),
            true,
        );
        c.text(
            subtitle,
            155.,
            100. + 6. * transition,
            204.,
            25.,
            13.,
            mix(c.sub, c.card, transition),
            false,
        );

        let time = match self.drag {
            Some(Drag::Seek(track, t)) if track == s.track => t,
            _ => s.position,
        };
        let frac = if s.duration > 0. {
            (time / s.duration) as f32
        } else {
            0.
        };
        slider(
            c,
            SEEK,
            frac,
            c.accent,
            SEEK.contains(self.pointer) || self.drag.is_some(),
            s.seekable,
        );
        c.text_num(&clock(time), 32., 192., 112., 22., 12., c.sub, false);
        c.center_num(
            &if s.duration > 0. {
                clock(s.duration)
            } else {
                "–:––".into()
            },
            301.,
            192.,
            66.,
            22.,
            12.,
            c.sub,
            false,
        );
        self.icon(c, PREV, "\u{e892}", 18., false);
        self.icon(
            c,
            PLAY,
            if s.playing { "\u{e769}" } else { "\u{e768}" },
            22.,
            true,
        );
        self.icon(c, NEXT, "\u{e893}", 18., false);
        if s.seekable {
            for (r, t) in [(REWIND, "−10 s"), (FORWARD, "+10 s")] {
                c.center(
                    t,
                    r.0,
                    r.1,
                    r.2,
                    r.3,
                    13.,
                    if r.contains(self.pointer) {
                        c.accent
                    } else {
                        c.sub
                    },
                    true,
                );
            }
        }
        c.fill(
            20.,
            319.,
            360.,
            50.,
            15.,
            if SOURCE.contains(self.pointer) {
                mix(c.card, c.fg, 0.06)
            } else {
                c.card
            },
        );
        c.text("播放来源", 38., 319., 83., 50., 13., c.sub, false);
        c.text(
            if source.is_empty() {
                "选择播放器"
            } else {
                &source
            },
            127.,
            319.,
            210.,
            50.,
            14.,
            c.fg,
            true,
        );
        c.icon("\u{e76c}", 337., 319., 28., 50., 13., c.sub);
    }

    fn draw_sources(&mut self, c: &Canvas, s: &Snapshot) {
        c.text("播放来源", 21., 12., 200., 38., 19., c.fg, true);
        if self.offset > 0 {
            self.icon(c, BACK, "\u{e70e}", 12., false)
        }
        if self.offset + 6 < s.sources.len() + 1 {
            self.icon(c, MORE, "\u{e70d}", 12., false)
        }
        self.offset = self.offset.min(s.sources.len().saturating_sub(5));
        let system = (String::new(), "跟随系统".to_owned());
        for (i, (id, name)) in std::iter::once(&system)
            .chain(s.sources.iter())
            .skip(self.offset)
            .take(6)
            .enumerate()
        {
            let selected = self.preferred.eq_ignore_ascii_case(id);
            let r = source_row(i);
            let y = r.1;
            c.fill(
                20.,
                y,
                360.,
                41.,
                12.,
                if selected || r.contains(self.pointer) {
                    mix(c.card, c.accent, 0.13)
                } else {
                    c.card
                },
            );
            c.text(name, 38., y, 290., 41., 14., c.fg, selected);
            if selected {
                c.icon("\u{e73e}", 336., y, 28., 41., 14., c.accent)
            }
        }
        self.button(c, RETURN_TO_MUSIC, "返回音乐", false);
    }

    fn draw_volume(&mut self, c: &Canvas, s: &Snapshot) {
        let level = s.volume.unwrap_or_default();
        c.text("音量", 22., 11., 60., 36., 19., c.fg, true);
        // 蓝牙外设电量徽章独立置于标题栏中段，绝不与下方应用混音器分页计数重叠
        if let Some(bt0) = s.bt_batteries.first() {
            let short_name: String = bt0.name.chars().take(7).collect();
            let badge = format!("🎧 {short_name} {}%", bt0.percent);
            c.tint(76., 16., 134., 26., 10., c.card, 0.85);
            c.center(&badge, 80., 16., 126., 26., 11., c.accent, false);
        }
        // 全局麦克风一键闭麦/开麦徽章按钮
        if let Some(muted) = s.mic_muted {
            let hot = MIC_BTN.contains(self.pointer);
            let bg = if muted {
                mix(c.card, 0xe66d53, 0.25)
            } else if hot {
                mix(c.card, c.accent, 0.16)
            } else {
                c.card
            };
            c.fill(MIC_BTN.0, MIC_BTN.1, MIC_BTN.2, MIC_BTN.3, 12., bg);
            c.icon(
                if muted { "\u{ec54}" } else { "\u{e720}" },
                MIC_BTN.0 + 6.,
                MIC_BTN.1,
                20.,
                MIC_BTN.3,
                13.,
                if muted { 0xe66d53 } else { c.accent },
            );
            c.text(
                if muted { "已闭麦" } else { "麦克风" },
                MIC_BTN.0 + 27.,
                MIC_BTN.1,
                46.,
                MIC_BTN.3,
                11.5,
                if muted { 0xe66d53 } else { c.fg },
                muted,
            );
        }
        let current = if s.volume.is_none() {
            "—".into()
        } else if s.muted {
            "已静音".into()
        } else {
            format!("{:.0}%", level * 100.)
        };
        c.center_num(&current, 298., 11., 88., 36., 17., c.accent, true);
        c.fill(20., 51., 360., 91., 18., c.card);
        let hot = DEVICE.contains(self.pointer);
        if hot {
            let Rect(x, y, w, h) = DEVICE;
            c.tint(x, y, w, h, 11., c.accent, 0.1);
        }
        c.text(
            if s.output.is_empty() {
                "暂无默认播放设备"
            } else {
                &s.output
            },
            38.,
            62.,
            190.,
            32.,
            15.,
            c.fg,
            true,
        );
        c.center("切换设备", 235., 62., 57., 32., 12., c.accent, false);
        c.icon("\u{e76c}", 291., 62., 17., 32., 11., c.accent);
        self.icon(
            c,
            MUTE,
            if s.muted { "\u{e74f}" } else { "\u{e995}" },
            18.,
            s.muted,
        );
        slider(
            c,
            OUTPUT,
            level,
            if s.muted { c.sub } else { c.accent },
            OUTPUT.contains(self.pointer) || matches!(self.drag, Some(Drag::Master)),
            s.volume.is_some(),
        );

        self.offset = self.offset.min(s.apps.len().saturating_sub(4));
        c.text("应用混音器", 22., 147., 102., 36., 15., c.fg, true);
        if s.apps.len() > 4 {
            c.text(
                &format!("{}–{} / {}", self.offset + 1, self.offset + 4, s.apps.len()),
                136.,
                147.,
                130.,
                36.,
                12.,
                c.sub,
                false,
            );
            if self.offset > 0 {
                self.icon(c, APP_UP, "\u{e70e}", 12., false)
            }
            if self.offset + 4 < s.apps.len() {
                self.icon(c, APP_DOWN, "\u{e70d}", 12., false)
            }
        }
        c.fill(20., 187., 360., 180., 18., c.card);
        if s.apps.is_empty() {
            c.icon("\u{e995}", 150., 222., 100., 50., 28., c.sub);
            c.center(
                "当前没有可调节的应用",
                24.,
                274.,
                352.,
                30.,
                14.,
                c.sub,
                false,
            );
        }
        for (i, app) in s.apps.iter().skip(self.offset).take(4).enumerate() {
            let y = 187. + i as f32 * 45.;
            if i > 0 {
                c.fill(35., y, 330., 1., 0., c.line)
            }
            c.text(&app.name, 35., y, 116., 45., 13., c.fg, false);
            let r = app_slider(i);
            let grabbed = r.contains(self.pointer)
                || matches!(self.drag,Some(Drag::App(pid)) if pid==app.pid);
            slider(
                c,
                r,
                app.volume,
                if app.muted { c.sub } else { c.accent },
                grabbed,
                true,
            );
            // 实时音频电平峰表微条（IAudioMeterInformation 峰值动态着色）
            if !app.muted && app.peak > 0.01 {
                let pw = (r.2 * app.peak.clamp(0., 1.)).max(3.);
                let pcol = if app.peak > 0.85 {
                    0xe66d53
                } else {
                    mix(0x22c55e, c.accent, app.peak)
                };
                c.tint(r.0, r.1 + r.3 - 5.5, pw, 2.5, 1.25, pcol, 0.85);
            }
            c.center(
                &format!("{:.0}", app.volume * 100.),
                291.,
                y,
                45.,
                45.,
                12.,
                c.sub,
                false,
            );
            self.icon(
                c,
                app_mute(i),
                if app.muted { "\u{e74f}" } else { "\u{e995}" },
                15.,
                app.muted,
            );
        }
    }

    fn scroll(&mut self, up: bool, length: usize, shown: usize) {
        let next = if up {
            self.offset.saturating_sub(1)
        } else {
            self.offset + 1
        };
        self.offset = next.min(length.saturating_sub(shown));
    }

    /// 只有跨过按钮边缘或拖动滑块时才需要新的音频快照。
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn needs_motion(&self, x: f32, y: f32) -> bool {
        if self.drag.is_some() {
            return true;
        }
        let crossed = |r: Rect| r.contains(self.pointer) != r.contains((x, y));
        match self.kind {
            Kind::Music if self.source_list => {
                [BACK, MORE, RETURN_TO_MUSIC].into_iter().any(crossed)
                    || (0..6).any(|i| crossed(source_row(i)))
            }
            Kind::Music => [SEEK, SOURCE, PLAY, PREV, NEXT, REWIND, FORWARD]
                .into_iter()
                .any(crossed),
            Kind::Volume if self.device_list => {
                [BACK, MORE, RETURN_TO_MUSIC].into_iter().any(crossed)
                    || (0..6).any(|i| crossed(source_row(i)))
            }
            Kind::Volume => {
                [OUTPUT, DEVICE, MUTE, MIC_BTN, APP_UP, APP_DOWN]
                    .into_iter()
                    .any(crossed)
                    || (0..4).any(|i| crossed(app_slider(i)) || crossed(app_mute(i)))
            }
        }
    }

    fn update_drag(&mut self, x: f32, commit: bool, a: &Audio, s: &Snapshot) {
        match self.drag {
            Some(Drag::Master) => a.set_volume(OUTPUT.fraction(x)),
            Some(Drag::App(pid)) => a.app_volume(pid, app_slider(0).fraction(x)),
            Some(Drag::Seek(track, _)) if track == s.track => {
                let pos = SEEK.fraction(x) as f64 * s.duration;
                if commit {
                    a.seek(track, pos)
                } else {
                    self.drag = Some(Drag::Seek(track, pos))
                }
            }
            _ => (),
        }
        if commit {
            self.drag = None
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn event(
        &mut self,
        msg: u32,
        w: WPARAM,
        _l: LPARAM,
        x: f32,
        y: f32,
        a: &Audio,
        s: &Snapshot,
        settings: &mut Value,
    ) -> bool {
        self.pointer = (x, y);
        let p = self.pointer;
        if matches!(msg, WM_CANCELMODE | WM_CAPTURECHANGED) {
            self.drag = None;
            return false;
        }
        if msg == WM_KEYDOWN {
            match VIRTUAL_KEY(w.0 as u16) {
                VK_ESCAPE if self.source_list || self.device_list => {
                    self.source_list = false;
                    self.device_list = false;
                    self.offset = 0;
                }
                VK_ESCAPE => return true,
                VK_SPACE if self.kind == Kind::Music && !self.source_list => a.control(0),
                VK_LEFT | VK_RIGHT
                    if self.kind == Kind::Music && s.seekable && !self.source_list =>
                {
                    a.seek(
                        s.track,
                        s.position + if w.0 == VK_LEFT.0 as usize { -5. } else { 5. },
                    )
                }
                VK_UP | VK_DOWN if self.kind == Kind::Volume && !self.device_list => a.set_volume(
                    s.volume.unwrap_or_default()
                        + if w.0 == VK_UP.0 as usize { 0.04 } else { -0.04 },
                ),
                _ => (),
            }
            return false;
        }
        if msg == WM_MOUSEWHEEL {
            let delta = (w.0 >> 16) as i16;
            let up = delta > 0;
            if self.source_list {
                self.scroll(up, s.sources.len() + 1, 6)
            } else if self.device_list {
                self.scroll(up, s.devices.len(), 6)
            } else if self.kind == Kind::Volume {
                if y >= 149. {
                    self.scroll(up, s.apps.len(), 4)
                } else {
                    a.wheel_volume(delta)
                }
            }
            return false;
        }
        if msg == WM_MOUSEMOVE || msg == WM_LBUTTONUP {
            if msg == WM_MOUSEMOVE && w.0 & 1 == 0 {
                self.drag = None
            }
            self.update_drag(x, msg == WM_LBUTTONUP, a, s);
            return false;
        }
        if msg != WM_LBUTTONDOWN && msg != WM_LBUTTONDBLCLK {
            return false;
        }
        self.drag = None;
        match self.kind {
            Kind::Music if self.source_list => {
                if BACK.contains(p) || MORE.contains(p) {
                    self.scroll(BACK.contains(p), s.sources.len() + 1, 6)
                } else if RETURN_TO_MUSIC.contains(p) {
                    self.source_list = false;
                    self.offset = 0
                } else if let Some(row) = (0..6).find(|&i| source_row(i).contains(p)) {
                    let i = self.offset + row;
                    let id = if i == 0 {
                        Some(String::new())
                    } else {
                        s.sources.get(i - 1).map(|t| t.0.clone())
                    };
                    if let Some(id) = id {
                        settings["PreferredMediaSource"] = Value::String(id);
                        return true;
                    }
                }
            }
            Kind::Music => {
                if PLAY.contains(p) {
                    a.control(0)
                } else if PREV.contains(p) {
                    a.control(-1)
                } else if NEXT.contains(p) {
                    a.control(1)
                } else if s.seekable && REWIND.contains(p) {
                    a.seek(s.track, s.position - 10.)
                } else if s.seekable && FORWARD.contains(p) {
                    a.seek(s.track, s.position + 10.)
                } else if s.seekable && SEEK.contains(p) {
                    self.drag = Some(Drag::Seek(s.track, s.position))
                } else if SOURCE.contains(p) {
                    self.source_list = true;
                    self.offset = 0;
                    self.preferred = settings["PreferredMediaSource"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                }
            }
            Kind::Volume if self.device_list => {
                if BACK.contains(p) || MORE.contains(p) {
                    self.scroll(BACK.contains(p), s.devices.len(), 6);
                } else if RETURN_TO_MUSIC.contains(p) {
                    self.device_list = false;
                    self.offset = 0;
                } else if let Some(row) = (0..6).find(|&i| source_row(i).contains(p))
                    && let Some(dev) = s.devices.get(self.offset + row)
                {
                    a.set_output_device(dev.id.clone());
                    self.device_list = false;
                    self.offset = 0;
                }
            }
            Kind::Volume => {
                if let Some(cur) = s.mic_muted
                    && MIC_BTN.contains(p)
                {
                    a.set_mic_muted(!cur);
                    return false;
                }
                if DEVICE.contains(p) {
                    a.refresh_devices();
                    self.device_list = true;
                    self.offset = 0;
                    return false;
                } else if MUTE.contains(p) {
                    a.set_mute(!s.muted)
                } else if OUTPUT.contains(p) && s.volume.is_some() {
                    self.drag = Some(Drag::Master)
                } else if APP_UP.contains(p) || APP_DOWN.contains(p) {
                    self.scroll(APP_UP.contains(p), s.apps.len(), 4)
                } else {
                    for (i, app) in s.apps.iter().skip(self.offset).take(4).enumerate() {
                        if app_slider(i).contains(p) {
                            self.drag = Some(Drag::App(app.pid))
                        }
                        if app_mute(i).contains(p) {
                            a.app_mute(app.pid, !app.muted)
                        }
                    }
                }
            }
        }
        self.update_drag(x, false, a, s);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_only_redraws_for_hover_changes_or_dragging() {
        let mut p = Panel::new("volume");
        assert!(!p.needs_motion(10., 10.));
        assert!(p.needs_motion(60., 75.));
        p.pointer = (60., 75.);
        assert!(!p.needs_motion(288., 75.));
        assert!(p.needs_motion(330., 75.));
        assert!(p.needs_motion(120., 115.));
        p.pointer = (120., 115.);
        assert!(!p.needs_motion(140., 115.));
        p.drag = Some(Drag::Master);
        assert!(p.needs_motion(140., 115.));
    }

    #[test]
    fn sliders_and_scroll_clamp_to_visible_ranges() {
        assert_eq!(OUTPUT.fraction(-10.), 0.);
        assert_eq!(SEEK.fraction(500.), 1.);
        assert_eq!(clock(3670.), "1:01:10");
        let mut p = Panel::new("volume");
        p.scroll(false, 5, 4);
        p.scroll(false, 5, 4);
        assert_eq!(p.offset, 1);
        p.scroll(true, 0, 4);
        assert_eq!(p.offset, 0);
    }
}
