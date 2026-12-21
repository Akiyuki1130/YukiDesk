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

fn title_width(title: &str) -> windows_core::Result<f32> {
    use windows::{Win32::Graphics::DirectWrite::*, core::w};
    unsafe {
        let f: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let format = f.CreateTextFormat(
            w!("Microsoft YaHei UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            13.,
            w!("zh-CN"),
        )?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let layout = f.CreateTextLayout(
            &title.encode_utf16().collect::<Vec<_>>(),
            &format,
            65536.,
            38.,
        )?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut metrics)?;
        Ok(metrics.width.ceil() + 1.)
    }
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
    fn new(p: &Pill, a: &audio::Snapshot) -> Self {
        let width = title_width(&p.name).unwrap_or_else(|_| name_width(&p.name));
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
            c.icon(p.symbol(), x + 7., 4. + y, 26., 38., 16., fg)
        } else {
            c.image(&self.thumb, 72, 72, x + 8., 10. + y, 26., 26.)
        }
        let width = p.width - 47.;
        c.clip(x + 38., 6., width, 34.);
        let extent = if animate {
            self.width.max(width) + 3.
        } else {
            width
        };
        c.text(
            &self.label,
            x + 38. - self.offset,
            4. + y,
            extent,
            38.,
            13.,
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
            self.previous = Some(std::mem::replace(&mut self.current, Song::new(p, a)));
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
        let extra = self.current.width - (p.width - 47.);
        self.current.offset = 0.;
        if animate && extra > 1. && !self.animating {
            let (offset, wait) = marquee(elapsed.saturating_sub(duration).as_secs_f32(), extra);
            self.current.offset = offset;
            if wait > 0. {
                self.resume = Some(now + Duration::from_secs_f32(wait))
            } else {
                self.animating = true
            }
        }
        self.current.draw(c, p, fg, y, animate);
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
            "thispc" => "\u{e770}",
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
        Some(v) if v >= 1048576. => format!("{:.1} M", v / 1048576.),
        Some(v) => format!("{:.0} K", v / 1024.),
        None => "—".into(),
    }
}
fn name_width(name: &str) -> f32 {
    name.chars()
        .map(|c| if c.is_ascii() { 7.8 } else { 14. })
        .sum()
}
pub fn build(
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
                    add(name, (name_width(name) + 46.).min(170.), path)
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
                add(&label, name_width(&label) + 34., "")
            }
            "cpu" if !combined => add(&format!("CPU  {}", percent(m.cpu)), 90., ""),
            "gpu" if !combined => add(&format!("GPU  {}", percent(gpu)), 90., ""),
            "memory" if !combined => add(&format!("内存  {}", percent(m.mem_percent())), 93., ""),
            "network" if !combined => {
                add(&format!("↓ {}  ↑ {}", rate(m.down), rate(m.up)), 145., "")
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
                    add(&t.join("   "), t.len() as f32 * 59. + 24., "")
                }
            }
            "spectrum" => add("", 94., ""),
            "music" if a.has_session => add(
                if a.title.is_empty() {
                    "正在播放"
                } else {
                    &a.title
                },
                174.,
                "",
            ),
            "volume" => add(
                if a.muted {
                    "静音".into()
                } else {
                    percent(a.volume.map(|v| v as f64 * 100.))
                }
                .as_str(),
                80.,
                "",
            ),
            "battery" => {
                if let Some(b) = m.battery {
                    add(&format!("{}%", b.percent), 84., "")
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
        p.push(Pill {
            id: "more",
            width: 38.,
            zone: 2,
            ..Default::default()
        });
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
    if !pills.iter().any(|p| p.id == "music") {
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
        if hover == Some(i) {
            c.tint(x, y, w, 38., 19., fg, 0.15)
        }
        match p.id {
            "settings" => c.snow(x + 19., 23., 10.5, fg),
            "spectrum" => {
                for (i, b) in a.bands.iter().enumerate() {
                    let h = 3. + b.clamp(0., 1.) * 21.;
                    c.fill(x + 12. + i as f32 * 4.5, 23. - h / 2., 2.6, h, 1.3, fg)
                }
            }
            "music" => MUSIC.with_borrow_mut(|m| {
                let playback = m.get_or_insert_with(|| NowPlaying {
                    current: Song::new(p, a),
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
            "volume" | "folders" | "favorites" | "battery" => {
                c.icon(
                    if p.id == "volume" && a.muted {
                        "\u{e74f}"
                    } else {
                        p.symbol()
                    },
                    x + 7.,
                    4.,
                    26.,
                    38.,
                    16.,
                    fg,
                );
                c.text(&p.name, x + 36., 4., w - 44., 38., 13., fg, false)
            }
            _ if p.name.is_empty() => c.icon(p.symbol(), x, 4., w, 38., 18., fg),
            _ => c.center(
                &p.name,
                x + 5.,
                4.,
                w - 10.,
                38.,
                if p.id == "clock" { 14. } else { 13. },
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
