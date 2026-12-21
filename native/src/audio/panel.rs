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
    Spectrum,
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
const SOURCE: Rect = Rect(20., 319., 360., 50.);
const MUTE: Rect = Rect(323., 59., 41., 41.);
const PLAY: Rect = Rect(171., 232., 58., 58.);
const PREV: Rect = Rect(93., 237., 48., 48.);
const NEXT: Rect = Rect(259., 237., 48., 48.);
const REWIND: Rect = Rect(22., 239., 46., 44.);
const FORWARD: Rect = Rect(332., 239., 46., 44.);
const BACK: Rect = Rect(313., 14., 32., 32.);
const MORE: Rect = Rect(351., 14., 32., 32.);
const APP_UP: Rect = Rect(313., 149., 32., 32.);
const APP_DOWN: Rect = Rect(351., 149., 32., 32.);
const PEAK: Rect = Rect(20., 319., 174., 50.);
const HOLD: Rect = Rect(206., 319., 174., 50.);

fn app_slider(i: usize) -> Rect {
    Rect(169., 194. + i as f32 * 45., 112., 32.)
}
fn app_mute(i: usize) -> Rect {
    Rect(336., 194. + i as f32 * 45., 32., 32.)
}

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
    preferred: String,
    track: u64,
    since: Instant,
    peaks: [f32; 16],
    pause: Option<[f32; 16]>,
    show_peaks: bool,
}

impl Panel {
    pub fn new(id: &str) -> Self {
        let kind = match id {
            "volume" => Kind::Volume,
            "spectrum" => Kind::Spectrum,
            _ => Kind::Music,
        };
        Self {
            kind,
            pointer: (-1., -1.),
            drag: None,
            offset: 0,
            source_list: false,
            preferred: String::new(),
            track: 0,
            since: Instant::now(),
            peaks: [0.; 16],
            pause: None,
            show_peaks: false,
        }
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
            Kind::Volume => self.draw_volume(c, s),
            Kind::Spectrum => self.draw_spectrum(c, s),
        }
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
        c.fill(20., 20., 360., 132., 20., c.card);
        c.fill(34., 34., 104., 104., 14., mix(c.card, c.accent, 0.15));
        if let Some(cover) = &s.cover {
            let scale = 104. / cover.width.max(cover.height) as f32;
            let (w, h) = (cover.width as f32 * scale, cover.height as f32 * scale);
            c.image(
                &cover.bgra,
                cover.width,
                cover.height,
                86. - w * 0.5,
                86. - h * 0.5,
                w,
                h,
            );
        } else {
            c.icon("\u{e995}", 34., 34., 104., 104., 38., c.accent)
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
        c.text(&clock(time), 32., 192., 112., 22., 12., c.sub, false);
        c.center(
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
            let y = 59. + i as f32 * 45.;
            let r = Rect(20., y, 360., 41.);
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
        self.button(c, Rect(20., 335., 360., 38.), "返回音乐", false);
    }

    fn draw_volume(&mut self, c: &Canvas, s: &Snapshot) {
        let level = s.volume.unwrap_or_default();
        c.text("音量", 22., 11., 180., 36., 19., c.fg, true);
        let current = if s.volume.is_none() {
            "—".into()
        } else if s.muted {
            "已静音".into()
        } else {
            format!("{:.0}%", level * 100.)
        };
        c.center(&current, 298., 11., 88., 36., 17., c.accent, true);
        c.fill(20., 51., 360., 91., 18., c.card);
        c.text(
            if s.output.is_empty() {
                "暂无默认播放设备"
            } else {
                &s.output
            },
            38.,
            62.,
            273.,
            32.,
            15.,
            c.fg,
            true,
        );
        self.icon(
            c,
            MUTE,
            if s.muted { "\u{e74f}" } else { "\u{e767}" },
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
        c.text("应用混音器", 22., 147., 115., 36., 15., c.fg, true);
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
                if app.muted { "\u{e74f}" } else { "\u{e767}" },
                15.,
                app.muted,
            );
        }
    }

    fn draw_spectrum(&mut self, c: &Canvas, s: &Snapshot) {
        let levels = self.pause.unwrap_or(s.bands);
        c.text("音频频谱", 22., 13., 170., 36., 19., c.fg, true);
        c.center(
            if self.pause.is_some() {
                "已定格"
            } else if levels == [0.; 16] {
                "等待播放"
            } else {
                "实时"
            },
            292.,
            13.,
            88.,
            36.,
            13.,
            c.sub,
            false,
        );
        c.fill(20., 59., 360., 242., 18., c.card);
        for i in 0..4 {
            c.fill(39., 89. + i as f32 * 57., 322., 1., 0., c.line)
        }
        for (i, &level) in levels.iter().enumerate() {
            let x = 42. + i as f32 * 20.2;
            let h = (level * 173.).max(5.);
            let color = mix(c.accent, c.fg, 0.34 * i as f32 / 15.);
            c.fill(x, 260. - h, 13., h, 6.5, color);
            if self.pause.is_none() {
                self.peaks[i] = self.peaks[i].max(level)
            }
            if self.show_peaks && self.peaks[i] > 0. {
                c.fill(x, 253. - self.peaks[i] * 173., 13., 3., 1.5, c.sub);
            }
        }
        c.text("低频", 40., 264., 62., 30., 12., c.sub, false);
        c.center("中频", 169., 264., 62., 30., 12., c.sub, false);
        c.center("高频", 315., 264., 55., 30., 12., c.sub, false);
        self.button(
            c,
            PEAK,
            if self.show_peaks {
                "清除峰值"
            } else {
                "记录峰值"
            },
            self.show_peaks,
        );
        self.button(
            c,
            HOLD,
            if self.pause.is_some() {
                "继续显示"
            } else {
                "定格频谱"
            },
            self.pause.is_some(),
        );
    }

    fn scroll(&mut self, up: bool, length: usize, shown: usize) {
        let next = if up {
            self.offset.saturating_sub(1)
        } else {
            self.offset + 1
        };
        self.offset = next.min(length.saturating_sub(shown));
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
        if msg == WM_KEYDOWN {
            match VIRTUAL_KEY(w.0 as u16) {
                VK_ESCAPE if self.source_list => {
                    self.source_list = false;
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
                VK_UP | VK_DOWN if self.kind == Kind::Volume => a.set_volume(
                    s.volume.unwrap_or_default()
                        + if w.0 == VK_UP.0 as usize { 0.04 } else { -0.04 },
                ),
                _ => (),
            }
            return false;
        }
        if msg == WM_MOUSEWHEEL {
            let up = (w.0 >> 16) as i16 > 0;
            if self.source_list {
                self.scroll(up, s.sources.len() + 1, 6)
            } else if self.kind == Kind::Volume {
                if y >= 149. {
                    self.scroll(up, s.apps.len(), 4)
                } else if let Some(level) = s.volume {
                    a.set_volume(level + if up { 0.04 } else { -0.04 })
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
                } else if Rect(20., 335., 360., 38.).contains(p) {
                    self.source_list = false;
                    self.offset = 0
                } else if Rect(20., 59., 360., 270.).contains(p) {
                    let i = self.offset + ((y - 59.) / 45.) as usize;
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
            Kind::Volume => {
                if MUTE.contains(p) {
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
            Kind::Spectrum => {
                if HOLD.contains(p) {
                    self.pause = if self.pause.is_some() {
                        None
                    } else {
                        Some(s.bands)
                    };
                } else if PEAK.contains(p) {
                    self.show_peaks = !self.show_peaks;
                    self.peaks = self.pause.unwrap_or(s.bands);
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
