use crate::{
    audio, clock,
    config::{MODULES, Pref},
    draw::Canvas,
    files,
    glass::Glass,
    metrics, os,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::RECT;

// 顶栏与桌面窗口同属一个界面线程。只在换歌时测量一次，换歌完成后释放旧封面。
thread_local! {
    static MUSIC:RefCell<Option<NowPlaying>>=const {RefCell::new(None)};
}

/// 短曲名仅在换歌过渡期间需要额外绘制。滚动两端停留时可回到普通时钟。
pub fn music_frame() -> bool {
    MUSIC.with_borrow(|m| {
        m.as_ref()
            .is_some_and(|m| m.animating || m.resume.is_some_and(|t| Instant::now() >= t))
    })
}

fn animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut enabled = 1i32;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            Default::default(),
        );
    }
    enabled != 0
}

const MEDIA_LEFT: f32 = 45.;
const MEDIA_PADDING: f32 = MEDIA_LEFT + 13.;
const MEDIA_MAX_WIDTH: f32 = 208.;
const MEDIA_FONT_SIZE: f32 = 13.;

fn media_title_width(c: &Canvas, title: &str) -> f32 {
    c.measure(title, MEDIA_FONT_SIZE).ceil() + 1.
}

struct Song {
    id: u64,
    label: String,
    width: f32,
    offset: f32,
    cover: Option<Arc<audio::Cover>>,
    thumb: Vec<u8>,
}

impl Song {
    fn new(c: &Canvas, p: &Pill, a: &audio::Snapshot) -> Self {
        let width = media_title_width(c, &p.name);
        let mut song = Self {
            id: a.track,
            label: p.name.clone(),
            width,
            offset: 0.,
            cover: None,
            thumb: vec![],
        };
        song.album(a);
        song
    }

    fn album(&mut self, a: &audio::Snapshot) {
        if let Some(cover) = &a.cover {
            if self
                .cover
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(cover, old))
            {
                return;
            }
            self.thumb = thumbnail(cover);
            self.cover = Some(cover.clone());
        } else {
            self.cover = None;
            self.thumb.clear()
        }
    }

    fn draw(&self, c: &Canvas, p: &Pill, fg: u32, y: f32, animate: bool) {
        let x = p.x;
        if self.thumb.is_empty() {
            c.icon(p.symbol(), x + 12., 4. + y, 26., 38., 16., fg)
        } else {
            c.image(&self.thumb, 72, 72, x + 12., 11. + y, 24., 24.)
        }
        let width = p.width - MEDIA_PADDING;
        c.clip(x + MEDIA_LEFT, 6., width, 34.);
        let extent = if animate {
            self.width.max(width) + 3.
        } else {
            width
        };
        c.text(
            &self.label,
            x + MEDIA_LEFT - self.offset,
            4. + y,
            extent,
            38.,
            MEDIA_FONT_SIZE,
            fg,
            false,
        );
        c.unclip();
    }
}

// 封面裁切到中心正方形，预乘透明圆角。Direct2D 后续帧只需上传 72×72 的图像。
fn thumbnail(cover: &audio::Cover) -> Vec<u8> {
    let w = cover.width as usize;
    let h = cover.height as usize;
    if w == 0 || h == 0 || w > 384 || h > 384 || cover.bgra.len() != w * h * 4 {
        return vec![];
    }
    let side = w.min(h);
    let mut out = vec![0; 72 * 72 * 4];
    for y in 0..72 {
        let sy = (h - side) / 2 + (2 * y + 1) * side / 144;
        for x in 0..72 {
            let sx = (w - side) / 2 + (2 * x + 1) * side / 144;
            let dx = ((x as f32 - 35.5).abs() - 17.).max(0.);
            let dy = ((y as f32 - 35.5).abs() - 17.).max(0.);
            let mask = (19.5 - (dx * dx + dy * dy).sqrt()).clamp(0., 1.);
            for k in 0..4 {
                out[(y * 72 + x) * 4 + k] =
                    (cover.bgra[(sy * w + sx) * 4 + k] as f32 * mask).round() as u8;
            }
        }
    }
    out
}

struct NowPlaying {
    current: Song,
    previous: Option<Song>,
    changed: Instant,
    enabled: bool,
    animating: bool,
    resume: Option<Instant>,
}

// 长歌名来回移动，端点停顿，缓入缓出。按实际经过的时间计算，丢帧不会改变速度。
fn marquee(elapsed: f32, distance: f32) -> (f32, f32) {
    let pause = 1.35;
    let duration = (distance / 30.).max(1.);
    let part = pause + duration;
    let t = elapsed.rem_euclid(2. * part);
    let (t, inverse) = if t < part {
        (t, false)
    } else {
        (t - part, true)
    };
    let linear = ((t - pause) / duration).clamp(0., 1.);
    let edge = (0.25 / duration).min(0.25);
    let fraction = if linear < edge {
        linear * linear / (2. * edge)
    } else if linear > 1. - edge {
        1. - edge - (1. - linear).powi(2) / (2. * edge)
    } else {
        linear - edge * 0.5
    };
    let travel = fraction / (1. - edge);
    (
        (if inverse { 1. - travel } else { travel }) * distance,
        (pause - t).max(0.),
    )
}

impl NowPlaying {
    fn draw(&mut self, c: &Canvas, p: &Pill, fg: u32, a: &audio::Snapshot, duration: Duration) {
        let now = Instant::now();
        if self.current.id != a.track || self.current.label != p.name {
            self.previous = Some(std::mem::replace(&mut self.current, Song::new(c, p, a)));
            self.changed = now;
            self.enabled = animations_enabled();
        } else {
            self.current.album(a)
        }
        self.animating = false;
        self.resume = None;
        let animate = self.enabled && !duration.is_zero();
        let elapsed = now.duration_since(self.changed);
        let mut y = 0.;
        c.clip(p.x + 6., 8., p.width - 12., 30.);
        if animate
            && elapsed < duration
            && let Some(old) = &self.previous
        {
            let t = elapsed.as_secs_f32() / duration.as_secs_f32();
            y = 31. * (1. - t * t * (3. - 2. * t));
            old.draw(c, p, fg, y - 31., true);
            self.animating = true;
        } else {
            self.previous = None
        }
        let extra = self.current.width - (p.width - MEDIA_PADDING);
        self.current.offset = 0.;
        if self.enabled && extra > 1. && !self.animating {
            let (offset, wait) = marquee(elapsed.saturating_sub(duration).as_secs_f32(), extra);
            self.current.offset = offset;
            if wait > 0. {
                self.resume = Some(now + Duration::from_secs_f32(wait))
            } else {
                self.animating = true
            }
        }
        self.current.draw(c, p, fg, y, self.enabled);
        c.unclip();
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pill {
    pub id: &'static str,
    pub name: String,
    pub path: String,
    pub x: f32,
    pub width: f32,
    pub zone: i32,
    pub keep: bool,
}
impl Pill {
    pub fn hit(&self, x: f32, y: f32) -> bool {
        (3.0..43.0).contains(&y) && x >= self.x && x < self.x + self.width
    }
    pub fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        MODULES
            .iter()
            .find(|a| a.0 == self.id)
            .map_or("更多", |v| v.1)
            .into()
    }
    pub fn symbol(&self) -> &'static str {
        match self.id {
            "power" => "\u{e7e8}",
            "thispc" => "\u{e7f4}",
            "recycle" => "\u{e74d}",
            "folders" => "\u{e838}",
            "favorites" => "\u{e734}",
            "music" => "\u{e8d6}",
            "volume" => "\u{e995}",
            "battery" => "\u{e83f}",
            "more" => "\u{e712}",
            "memory" => "\u{e950}",
            "network" => "\u{e774}",
            "clock" => "\u{e823}",
            "settings" => "\u{e713}",
            _ => "\u{e9d9}",
        }
    }
    pub fn zone_rect(&self, dpi: f32) -> RECT {
        RECT {
            left: (self.x * dpi) as i32,
            right: ((self.x + self.width) * dpi) as i32,
            top: 0,
            bottom: (46. * dpi) as i32,
        }
    }
}
pub fn percent(p: Option<f64>) -> String {
    p.map_or("—".into(), |v| format!("{v:.0}%"))
}
fn rate(p: Option<f64>) -> String {
    match p {
        Some(mut v) => {
            let mut unit = "K";
            v /= 1024.;
            for next in ["M", "G", "T"] {
                if v < 999.5 {
                    break;
                }
                v /= 1024.;
                unit = next;
            }
            if unit != "K" && v < 9.95 {
                format!("{v:.1}{unit}")
            } else {
                format!("{v:.0}{unit}")
            }
        }
        None => "—".into(),
    }
}
fn name_width(name: &str) -> f32 {
    name.chars()
        .map(|c| if c.is_ascii() { 7.8 } else { 14. })
        .sum()
}
// 测量和绘制共用字号，留白不随文字调整而改变。
fn label_size(id: &str) -> f32 {
    match id {
        "folders" | "clock" => 13.5,
        "cpu" | "gpu" | "memory" | "performance" => 12.75,
        "network" => 12.5,
        _ => 13.,
    }
}
pub fn build(
    c: &Canvas,
    s: &Value,
    folders: &[String],
    a: &audio::Snapshot,
    m: &metrics::Snapshot,
    clock: &clock::Clock,
) -> Vec<Pill> {
    let mut out = Vec::new();
    let combined = s.yes("CombinePerfModules");
    let gpu = m.gpu(s.str("MonitorGpuLuid")).and_then(|g| g.usage);
    for row in s.items("BarLayout") {
        let Some(&(id, _, key, _)) = MODULES.iter().find(|v| v.0 == row.str("Id")) else {
            continue;
        };
        if !key.is_empty() && !s.yes(key) && id != "favorites" {
            continue;
        }
        let size = label_size(id);
        let mut add = |name: &str, width: f32, path: &str| {
            out.push(Pill {
                id,
                name: name.into(),
                width,
                path: path.into(),
                x: 0.,
                zone: row.num("Zone"),
                keep: row.yes("KeepVisible"),
            })
        };
        match id {
            "settings" | "power" | "thispc" => add("", 38., ""),
            "recycle" => add("", 38., files::BIN),
            "folders" => {
                for path in folders {
                    let name = std::path::Path::new(path)
                        .file_name()
                        .and_then(|x| x.to_str())
                        .unwrap_or(path);
                    add(name, (c.measure(name, size).ceil() + 46.).min(170.), path)
                }
            }
            "favorites" => {
                if s.yes("ShowFavorites") {
                    add("常用", 77., "")
                }
                for l in s
                    .items("DesktopLinks")
                    .iter()
                    .filter(|v| v.yes("OnBar") && os::supported(v.str("Target")))
                {
                    let name = l.str("Title");
                    add(name, (name_width(name) + 46.).min(150.), l.str("Target"))
                }
            }
            "clock" => {
                let label = clock.label(s);
                add(&label, c.measure(&label, size).ceil() + 24., "")
            }
            "cpu" | "gpu" | "memory" if !combined => {
                let (title, value) = match id {
                    "cpu" => ("CPU", m.cpu),
                    "gpu" => ("GPU", gpu),
                    _ => ("内存", m.mem_percent()),
                };
                let label = format!("{title} {}", percent(value));
                let width = c
                    .measure(&label, size)
                    .max(c.measure(&format!("{title} 88%"), size))
                    .ceil()
                    + 17.;
                add(&label, width, "")
            }
            "network" if !combined => {
                let label = format!("↓{}  ↑{}", rate(m.down), rate(m.up));
                let width = c
                    .measure("↓9.9M  ↑9.9M", size)
                    .max(c.measure(&label, size))
                    .ceil()
                    + 19.;
                add(&label, width, "")
            }
            "performance" if combined => {
                let t = [
                    ("ShowMonitorCpu", format!("C {}", percent(m.cpu))),
                    ("ShowMonitorGpu", format!("G {}", percent(gpu))),
                    (
                        "ShowMonitorMemory",
                        format!("M {}", percent(m.mem_percent())),
                    ),
                    ("ShowMonitorNetwork", format!("↓ {}", rate(m.down))),
                ]
                .into_iter()
                .filter(|(key, _)| s.yes(key))
                .map(|(_, v)| v)
                .collect::<Vec<_>>();
                if !t.is_empty() {
                    let label = t.join("  ");
                    add(&label, c.measure(&label, size).ceil() + 20., "")
                }
            }
            "spectrum" => add("", 125., ""),
            "music" => {
                let title = if !a.has_session {
                    "媒体控制"
                } else if a.title.trim().is_empty() {
                    "正在播放"
                } else {
                    a.title.trim()
                };
                let width = (media_title_width(c, title) + MEDIA_PADDING).min(MEDIA_MAX_WIDTH);
                add(title, width, "")
            }
            "volume" => add(
                if a.muted {
                    "静音".into()
                } else {
                    percent(a.volume.map(|v| v as f64 * 100.))
                }
                .as_str(),
                76.,
                "",
            ),
            "battery" => {
                if let Some(b) = m.battery {
                    add(&format!("{}%", b.percent), 76., "")
                }
            }
            _ => {}
        }
    }
    out
}
pub fn arrange(mut p: Vec<Pill>, width: f32) -> (Vec<Pill>, Vec<Pill>) {
    let space = (width - 16.).max(0.);
    let mut used: f32 = p.iter().map(|v| v.width + 6.).sum();
    let mut overflow = vec![];
    if used > space {
        used += 44.;
        while used > space && !p.is_empty() {
            let index = p
                .iter()
                .rposition(|v| !v.keep)
                .or_else(|| p.iter().rposition(|v| v.id != "settings"))
                .unwrap_or(p.len() - 1);
            let v = p.remove(index);
            used -= v.width + 6.;
            overflow.push(v);
        }
        if overflow.iter().any(|v| v.id != "spectrum") {
            p.push(Pill {
                id: "more",
                width: 38.,
                zone: 2,
                ..Default::default()
            });
        }
        overflow.reverse();
    }
    let mut zones = [0.; 3];
    for v in &p {
        zones[v.zone as usize] += v.width + 6.;
    }
    let right = width - 5. - zones[2];
    let center = ((width - zones[1] + 6.) * 0.5)
        .min(right - zones[1])
        .max(11. + zones[0]);
    let mut positions = [11., center, right];
    for v in &mut p {
        let at = &mut positions[v.zone as usize];
        v.x = *at;
        *at += v.width + 6.;
    }
    (p, overflow)
}
pub fn paint(
    c: &Canvas,
    s: &Value,
    g: &Glass,
    pills: &[Pill],
    hover: Option<usize>,
    a: &audio::Snapshot,
) {
    if !a.has_session || !pills.iter().any(|p| p.id == "music") {
        MUSIC.with_borrow_mut(|m| *m = None)
    }
    let glass = s.num("PillMaterial") >= 3;
    if glass && s.dec("GlassGapFill") > 0. {
        g.paint(c, 0., 0., c.w, c.h, 0., s);
    } else {
        c.tint(
            0.,
            0.,
            c.w,
            c.h,
            0.,
            s.rgb("BarBgColor"),
            s.dec("BarBgOpacity"),
        );
    }
    for (i, p) in pills.iter().enumerate() {
        let x = p.x;
        let w = p.width;
        let y = 4.;
        let dark = if glass {
            g.paint(c, x, y, w, 38., 19., s)
        } else {
            None
        };
        if dark.is_none() {
            c.tint(
                x,
                y,
                w,
                38.,
                19.,
                s.rgb("ThemeColor"),
                s.dec("ThemeOpacity").max(0.05),
            );
        }
        let mut fg = s.rgb("ThemeTextColor");
        if s.yes("FollowCapsuleBackground") {
            let base = s.rgb("ThemeColor");
            let lum = (base >> 16) * 299 + (base >> 8 & 255) * 587 + (base & 255) * 114;
            fg = if dark.unwrap_or(lum < 145000) {
                0xffffff
            } else {
                0x18161a
            }
        }
        if s.yes("BorderEnabled") {
            c.border(
                x + 0.5,
                y + 0.5,
                w - 1.,
                37.,
                18.5,
                s.rgb("BorderColor"),
                s.dec("BorderOpacity"),
                s.dec("BorderThickness").clamp(0., 4.),
            )
        }
        if hover == Some(i) && p.id != "spectrum" {
            c.tint(x, y, w, 38., 19., fg, 0.15)
        }
        match p.id {
            "settings" => c.snow(x + 19., 23., 10., fg),
            "power" | "thispc" | "recycle" => c.icon(p.symbol(), x, 4., w, 38., 17., fg),
            "spectrum" => {
                for (i, b) in a.bands.iter().enumerate() {
                    let v = b.clamp(0., 1.);
                    let h = 1.6 + 18.4 * v;
                    c.tint(
                        x + (w - 93.2) * 0.5 + i as f32 * 6.,
                        33. - h,
                        3.2,
                        h,
                        1.5,
                        fg,
                        0.4 + 0.6 * v,
                    )
                }
            }
            "music" if !a.has_session => {
                c.icon(p.symbol(), x + 12., 4., 26., 38., 16., fg);
                c.text(
                    &p.name,
                    x + MEDIA_LEFT,
                    4.,
                    w - MEDIA_PADDING,
                    38.,
                    MEDIA_FONT_SIZE,
                    fg,
                    false,
                );
            }
            "music" => MUSIC.with_borrow_mut(|m| {
                let playback = m.get_or_insert_with(|| NowPlaying {
                    current: Song::new(c, p, a),
                    previous: None,
                    changed: Instant::now(),
                    enabled: animations_enabled(),
                    animating: false,
                    resume: None,
                });
                playback.draw(
                    c,
                    p,
                    fg,
                    a,
                    Duration::from_millis(s.num("AnimationDurationMs").clamp(0, 1200) as u64),
                );
            }),
            "volume" | "battery" => {
                let text_w = c.measure(&p.name, 13.).ceil() + 1.;
                let left = x + (w - 18. - 6. - text_w) * 0.5;
                c.icon(
                    if p.id == "volume" && a.muted {
                        "\u{e74f}"
                    } else {
                        p.symbol()
                    },
                    left,
                    4.,
                    18.,
                    38.,
                    18.,
                    fg,
                );
                c.center(&p.name, left + 24., 4., text_w, 38., 13., fg, false)
            }
            "folders" | "favorites" => {
                c.icon(p.symbol(), x + 7., 4., 26., 38., 16., fg);
                c.text(
                    &p.name,
                    x + 36.,
                    4.,
                    w - 44.,
                    38.,
                    label_size(p.id),
                    fg,
                    false,
                )
            }
            _ if p.name.is_empty() => c.icon(p.symbol(), x, 4., w, 38., 18., fg),
            _ => c.center(
                &p.name,
                x + 5.,
                4.,
                w - 10.,
                38.,
                label_size(p.id),
                fg,
                false,
            ),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_capsules_fit_at_high_dpi() {
        for dpi in [1., 1.25, 1.5, 2.] {
            let canvas = Canvas::new(1920, (46. * dpi) as i32, dpi).unwrap();
            let mut s = serde_json::json!({"ShowDate":true,"ShowWeekday":true});
            crate::config::normalize(&mut s, std::path::Path::new(r"C:\test"));
            let mut sample = metrics::Snapshot::default();
            sample.cpu = Some(100.);
            sample.down = Some(999. * 1048576.);
            sample.up = Some(9.8 * 1048576.);
            let audio = audio::Snapshot {
                has_session: true,
                title: "用于检查高分辨率胶囊宽度上限的长歌名".into(),
                volume: Some(1.),
                ..Default::default()
            };
            let folders = [r"C:\test\工作文件".into()];
            let pills = build(
                &canvas,
                &s,
                &folders,
                &audio,
                &sample,
                &clock::Clock::default(),
            );
            let pill = |id: &str| pills.iter().find(|p| p.id == id).unwrap();
            let clock = pill("clock");
            let pad = clock.width - canvas.measure(&clock.name, label_size(clock.id));
            assert!((24.0..25.0).contains(&pad));
            let folder = pill("folders");
            let pad = folder.width - canvas.measure(&folder.name, label_size(folder.id));
            assert!((46.0..47.0).contains(&pad));
            for (key, max) in [
                ("cpu", 90.),
                ("gpu", 90.),
                ("memory", 93.),
                ("network", 145.),
            ] {
                let p = pill(key);
                assert!(p.width < max && canvas.measure(&p.name, label_size(key)) <= p.width - 12.);
            }
            assert_eq!(pill("spectrum").width, 125.);
            assert_eq!(pill("music").width, MEDIA_MAX_WIDTH);
            assert!(canvas.measure("100%", 13.) + 24. <= pill("volume").width);
        }
    }
    #[test]
    fn music_toggle_keeps_a_compact_entry_before_a_media_session() {
        let canvas = Canvas::new(1280, 46, 1.).unwrap();
        let mut settings = serde_json::json!({"ShowMusic":true});
        crate::config::normalize(&mut settings, std::path::Path::new(r"C:\test"));
        let music = |s: &Value, audio: &audio::Snapshot| {
            build(
                &canvas,
                s,
                &[],
                audio,
                &metrics::Snapshot::default(),
                &clock::Clock::default(),
            )
            .into_iter()
            .find(|p| p.id == "music")
        };
        let idle = music(&settings, &audio::Snapshot::default()).unwrap();
        assert_eq!(idle.name, "媒体控制");
        let active = music(
            &settings,
            &audio::Snapshot {
                has_session: true,
                title: "光".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(active.name, "光");
        assert_eq!(
            active.width,
            MEDIA_PADDING + media_title_width(&canvas, "光")
        );
        assert!(active.width < idle.width);
        settings["ShowMusic"] = false.into();
        assert!(music(&settings, &audio::Snapshot::default()).is_none());
    }
    #[test]
    fn ticker_has_two_stable_endpoints() {
        assert_eq!(marquee(0., 90.).0, 0.);
        assert_eq!(marquee(5., 90.).0, 90.);
        for i in 0..1000 {
            let (offset, pause) = marquee(i as f32 * 0.1, 90.);
            assert!((0.0..=90.0).contains(&offset));
            assert!(pause >= 0.);
        }
    }
    #[test]
    fn album_corner_mask_preserves_opaque_center() {
        let cover = audio::Cover {
            width: 2,
            height: 3,
            bgra: vec![255; 24],
        };
        let icon = thumbnail(&cover);
        assert_eq!(icon.len(), 72 * 72 * 4);
        assert_eq!(icon[3], 0);
        assert_eq!(icon[(36 * 72 + 36) * 4 + 3], 255);
    }
    #[test]
    fn no_collisions() {
        for w in (280..2500).step_by(29) {
            let v = (0..20)
                .map(|i| Pill {
                    width: 46. + i as f32 * 5.,
                    zone: i % 3,
                    keep: i == 2,
                    ..Default::default()
                })
                .collect();
            let (mut p, o) = arrange(v, w as f32);
            assert_eq!(p.len() + o.len(), 20 + usize::from(!o.is_empty()));
            p.sort_by(|a, b| a.x.total_cmp(&b.x));
            for pair in p.windows(2) {
                assert!(pair[0].x + pair[0].width <= pair[1].x)
            }
            assert!(p.last().is_none_or(|x| x.x + x.width <= w as f32));
        }
    }
}
