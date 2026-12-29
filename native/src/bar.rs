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
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::RECT;

/// 单块顶栏（主屏或副屏）独立持有的媒体胶囊过渡、跑马灯与专辑主色状态，避免多屏共享冲突。
#[derive(Default)]
pub struct MusicBarState {
    inner: Option<NowPlaying>,
    accent_cover_ptr: usize,
    accent_thumb: Vec<u8>,
    accent_thumb_id: u64,
    accent_color: Option<u32>,
}

impl MusicBarState {
    /// 短曲名仅在换歌过渡期间需要额外绘制。滚动两端停留时可回到普通时钟。
    pub fn needs_frame(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|m| m.animating || m.resume.is_some_and(|t| Instant::now() >= t))
    }

    pub fn clear(&mut self) {
        self.inner = None;
    }

    /// 预同步专辑缩略图与主色（按封面指针单次计算并复用于频谱与音乐胶囊，消除双算与色偏）。
    fn sync_album_accent(&mut self, a: &audio::Snapshot) {
        if let Some(cover) = &a.cover {
            let ptr = Arc::as_ptr(cover) as usize;
            if ptr != self.accent_cover_ptr {
                self.accent_cover_ptr = ptr;
                self.accent_thumb = thumbnail(cover);
                self.accent_thumb_id = if self.accent_thumb.is_empty() {
                    0
                } else {
                    crate::draw::next_bitmap_id()
                };
                self.accent_color = (!self.accent_thumb.is_empty())
                    .then(|| crate::draw::dominant_color(&self.accent_thumb, 72, 72));
            }
        } else {
            self.accent_cover_ptr = 0;
            self.accent_thumb.clear();
            self.accent_thumb_id = 0;
            self.accent_color = None;
        }
    }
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
    dpi_bits: u32,
    offset: f32,
    cover: Option<Arc<audio::Cover>>,
    thumb: Vec<u8>,
    thumb_id: u64,
}

impl Song {
    fn new(c: &Canvas, p: &Pill, a: &audio::Snapshot, cached: (&[u8], u64)) -> Self {
        let width = media_title_width(c, &p.name);
        let mut song = Self {
            id: a.track,
            label: p.name.clone(),
            width,
            dpi_bits: c.dpi.to_bits(),
            offset: 0.,
            cover: None,
            thumb: vec![],
            thumb_id: 0,
        };
        song.album(a, cached);
        song
    }

    fn album(&mut self, a: &audio::Snapshot, cached: (&[u8], u64)) {
        if let Some(cover) = &a.cover {
            if self
                .cover
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(cover, old))
            {
                return;
            }
            self.thumb = cached.0.to_vec();
            self.thumb_id = cached.1;
            self.cover = Some(cover.clone());
        } else {
            self.cover = None;
            self.thumb.clear();
            self.thumb_id = 0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        c: &Canvas,
        p: &Pill,
        fg: u32,
        bar_y: f32,
        pill_h: f32,
        y_off: f32,
        animate: bool,
    ) {
        let x = p.x;
        let thumb_y = bar_y + (pill_h - 24.) * 0.5 + y_off;
        if self.thumb.is_empty() {
            c.icon(p.symbol(), x + 12., bar_y + y_off, 26., pill_h, 16., fg)
        } else {
            c.image_cached(
                self.thumb_id,
                &self.thumb,
                72,
                72,
                x + 12.,
                thumb_y,
                24.,
                24.,
            )
        }
        let width = p.width - MEDIA_PADDING;
        let clip_y = bar_y + 2.;
        let clip_h = (pill_h - 4.).max(16.);
        c.clip(x + MEDIA_LEFT, clip_y, width, clip_h);
        // 长标题跑马灯使用 Direct2D 透明度遮罩层对文字自身做两端平滑羽化，
        // 绝不在透明液态玻璃上绘制 bg_hint 矩形渐变补丁。
        let faded = if animate && self.width > width + 1. {
            let fade_w = 14f32.min(width * 0.22);
            let left_fade = self.offset.clamp(0., fade_w);
            let right_fade = (self.width - width - self.offset).clamp(0., fade_w);
            c.push_horizontal_fade_layer(
                x + MEDIA_LEFT,
                clip_y,
                width,
                clip_h,
                left_fade,
                right_fade,
            )
        } else {
            false
        };
        let extent = if animate {
            self.width.max(width) + 3.
        } else {
            width
        };
        c.text(
            &self.label,
            x + MEDIA_LEFT - self.offset,
            bar_y + y_off,
            extent,
            pill_h,
            MEDIA_FONT_SIZE,
            fg,
            false,
        );
        if faded {
            c.pop_layer();
        }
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
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        c: &Canvas,
        p: &Pill,
        fg: u32,
        bar_y: f32,
        pill_h: f32,
        a: &audio::Snapshot,
        duration: Duration,
        cached_thumb: (&[u8], u64),
        accent_color: u32,
    ) {
        let now = Instant::now();
        if self.current.id != a.track || self.current.label != p.name {
            self.previous = Some(std::mem::replace(
                &mut self.current,
                Song::new(c, p, a, cached_thumb),
            ));
            self.changed = now;
            self.enabled = animations_enabled();
        } else {
            if self.current.dpi_bits != c.dpi.to_bits() {
                self.current.width = media_title_width(c, &self.current.label);
                self.current.dpi_bits = c.dpi.to_bits();
            }
            self.current.album(a, cached_thumb)
        }
        self.animating = false;
        self.resume = None;
        let animate = self.enabled && !duration.is_zero();
        let elapsed = now.duration_since(self.changed);
        let mut y_off = 0.;
        let slide = (pill_h - 6.).max(22.);
        c.clip(p.x + 6., bar_y + 3., p.width - 12., (pill_h - 6.).max(18.));
        if animate
            && elapsed < duration
            && let Some(old) = &self.previous
        {
            let t = elapsed.as_secs_f32() / duration.as_secs_f32();
            y_off = slide * (1. - t * t * (3. - 2. * t));
            old.draw(c, p, fg, bar_y, pill_h, y_off - slide, true);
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
        self.current
            .draw(c, p, fg, bar_y, pill_h, y_off, self.enabled);
        c.unclip();
        // 音乐胶囊底边 2px 专辑主色进度微光条（随密度自适应底部位置，绝不掉出胶囊外）
        if a.duration > 0.5 && a.position >= 0. {
            let frac = (a.position / a.duration).clamp(0., 1.) as f32;
            let bar_w = (p.width - 36.).max(8.);
            let bx = p.x + 18.;
            let py = bar_y + pill_h - 3.0;
            c.tint(bx, py, bar_w, 1.8, 0.9, fg, 0.14);
            if frac > 0.01 {
                c.tint(bx, py, bar_w * frac, 1.8, 0.9, accent_color, 0.92);
            }
        }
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
    pub fn hit_in(&self, x: f32, y: f32, bar_h: f32) -> bool {
        y >= 2.0 && y <= (bar_h - 2.0).max(20.0) && x >= self.x && x < self.x + self.width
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
            "plugin" => "\u{ea86}",
            _ => "\u{e9d9}",
        }
    }
    pub fn zone_rect_in(&self, dpi: f32, bar_h: f32) -> RECT {
        RECT {
            left: (self.x * dpi) as i32,
            right: ((self.x + self.width) * dpi) as i32,
            top: 0,
            bottom: (bar_h * dpi).round() as i32,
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
    build_with_widgets(c, s, folders, a, m, clock, &[], false)
}

#[allow(clippy::too_many_arguments)]
pub fn build_with_widgets(
    c: &Canvas,
    s: &Value,
    folders: &[String],
    a: &audio::Snapshot,
    m: &metrics::Snapshot,
    clock: &clock::Clock,
    widgets: &[crate::modules::WidgetState],
    show_empty_folder: bool,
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
                if folders.is_empty() && show_empty_folder {
                    let name = "小文件夹";
                    add(name, (c.measure(name, size).ceil() + 46.).min(170.), "");
                } else {
                    for path in folders {
                        let name = std::path::Path::new(path)
                            .file_name()
                            .and_then(|x| x.to_str())
                            .unwrap_or(path);
                        add(name, (c.measure(name, size).ceil() + 46.).min(170.), path)
                    }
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
                    add(
                        name,
                        (c.measure(name, size).ceil() + 46.).min(160.),
                        l.str("Target"),
                    )
                }
            }
            "clock" => {
                let label = clock.label(s);
                add(&label, c.measure_num(&label, size).ceil() + 24., "")
            }
            "cpu" | "gpu" | "memory" if !combined => {
                let (title, value) = match id {
                    "cpu" => ("CPU", m.cpu),
                    "gpu" => ("GPU", gpu),
                    _ => ("内存", m.mem_percent()),
                };
                let label = format!("{title} {}", percent(value));
                let width = c
                    .measure_num(&label, size)
                    .max(c.measure_num(&format!("{title} 88%"), size))
                    .ceil()
                    + 17.;
                add(&label, width, "")
            }
            "network" if !combined => {
                let label = format!("↓{}  ↑{}", rate(m.down), rate(m.up));
                let width = c
                    .measure_num("↓9.9M  ↑9.9M", size)
                    .max(c.measure_num(&label, size))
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
                    add(&label, c.measure_num(&label, size).ceil() + 20., "")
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
    for w in widgets {
        use crate::modules::BarModule;
        let text = w.label();
        let width = (c.measure(&text, 12.5).ceil() + 34.).clamp(48., 190.);
        out.push(Pill {
            id: "plugin",
            name: text,
            path: w.action.clone(),
            x: 0.,
            width,
            zone: w.zone.clamp(0, 2),
            keep: false,
        });
    }
    out
}
pub fn arrange(mut p: Vec<Pill>, width: f32) -> (Vec<Pill>, Vec<Pill>) {
    let space = (width - 16.).max(0.);
    let zone_gaps = |items: &[Pill], has_more: bool| -> f32 {
        let z0 = items.iter().any(|v| v.zone.clamp(0, 2) == 0);
        let z1 = items.iter().any(|v| v.zone.clamp(0, 2) == 1);
        let z2 = has_more || items.iter().any(|v| v.zone.clamp(0, 2) == 2);
        (if z0 && z1 { 6. } else { 0. }) + (if z1 && z2 { 6. } else { 0. })
    };
    let mut used: f32 = p.iter().map(|v| v.width + 6.).sum();
    let mut overflow = vec![];
    if used + zone_gaps(&p, false) > space {
        used += 44.;
        while used + zone_gaps(&p, true) > space && !p.is_empty() {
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
        zones[v.zone.clamp(0, 2) as usize] += v.width + 6.;
    }
    let right = (width - 5. - zones[2]).max(5.);
    // 分区间预留额外 6px 安全间距，防止分段多岛（BarStyle == 1）窄屏相邻岛屿贴死压边。
    let gap = if zones[0] > 0. && zones[1] > 0. { 6. } else { 0. };
    let r_gap = if zones[1] > 0. && zones[2] > 0. { 6. } else { 0. };
    let center = ((width - zones[1] + 6.) * 0.5)
        .min((right - zones[1] - r_gap).max(11.))
        .max(11. + zones[0] + gap);
    let mut positions = [11., center, right];
    for v in &mut p {
        let at = &mut positions[v.zone.clamp(0, 2) as usize];
        v.x = *at;
        *at += v.width + 6.;
    }
    (p, overflow)
}

/// 返回分段多岛（`BarStyle == 1`）或悬浮长岛（`BarStyle == 2`）的实际绘制矩形，
/// 供渲染与 `WM_NCHITTEST` 命中测试共用，彻底消除岛内缝隙点击穿透。
pub fn island_rects(pills: &[Pill], bar_w: f32, s: &Value) -> Vec<(f32, f32, f32, f32)> {
    let bar_style = s.num("BarStyle").clamp(0, 3);
    let pill_h = pill_height(s);
    let bh = bar_height(s);
    let y = ((bh - pill_h) * 0.5).max(0.);
    let mut out = Vec::new();
    if bar_style == 1 {
        for zone in 0..3i32 {
            let mut min_x = f32::INFINITY;
            let mut max_r = f32::NEG_INFINITY;
            for p in pills.iter().filter(|p| p.zone.clamp(0, 2) == zone) {
                min_x = min_x.min(p.x);
                max_r = max_r.max(p.x + p.width);
            }
            if min_x.is_finite() && max_r > min_x {
                let ix = (min_x - 3.).max(2.);
                let iw = (max_r - min_x + 6.).min((bar_w - ix - 2.).max(0.));
                if iw > 0. {
                    out.push((ix, y, iw, pill_h));
                }
            }
        }
    } else if bar_style == 2 && !pills.is_empty() {
        let min_x = pills.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_r = pills
            .iter()
            .map(|p| p.x + p.width)
            .fold(f32::NEG_INFINITY, f32::max);
        let ix = (min_x - 5.).max(4.);
        let iw = (max_r - min_x + 10.).min((bar_w - ix - 4.).max(0.));
        if iw > 0. {
            out.push((ix, y, iw, pill_h));
        }
    }
    out
}

/// 计算 DComp 硬件合成 Pass 0 的预乘清屏底色（确保 `BarBgOpacity` 位于液态玻璃胶囊下方）。
pub fn dcomp_bar_bg_premul(s: &Value) -> [f32; 4] {
    let bar_style = s.num("BarStyle").clamp(0, 3);
    let glass = s.num("PillMaterial") >= 3;
    if bar_style != 3 && !(glass && s.dec("GlassGapFill") > 0.) {
        let a = s.dec("BarBgOpacity").clamp(0., 1.);
        if a > 0.001 {
            let rgb = s.rgb("BarBgColor");
            let r = ((rgb >> 16) & 255) as f32 / 255.;
            let g = ((rgb >> 8) & 255) as f32 / 255.;
            let b = (rgb & 255) as f32 / 255.;
            return [r * a, g * a, b * a, a];
        }
    }
    [0., 0., 0., 0.]
}
fn volume_glyph(a: &audio::Snapshot) -> &'static str {
    if a.muted {
        return "\u{e74f}";
    }
    match a.volume.unwrap_or(1.) {
        v if v <= 0.01 => "\u{e74f}",
        v if v <= 0.33 => "\u{e993}",
        v if v <= 0.66 => "\u{e994}",
        _ => "\u{e995}",
    }
}

/// 按顶栏密度（0 紧凑 / 1 标准 / 2 舒展）返回逻辑顶栏总高度（与默认 46px 保持兼容）。
pub fn bar_height(s: &Value) -> f32 {
    match s.num("BarDensity") {
        0 => 42.,
        2 => 50.,
        _ => 46.,
    }
}

/// 按顶栏密度返回胶囊视觉高度。
pub fn pill_height(s: &Value) -> f32 {
    (bar_height(s) - 8.).max(30.)
}

/// 按胶囊圆角风格（0 全圆 / 1 柔和 12px / 2 现代方圆 8px）返回圆角半径。
pub fn pill_radius(s: &Value, pill_h: f32) -> f32 {
    match s.num("CapsuleRadius") {
        1 => 12f32.min(pill_h * 0.5),
        2 => 8f32.min(pill_h * 0.5),
        _ => pill_h * 0.5,
    }
}

pub fn paint(
    c: &Canvas,
    s: &Value,
    g: &Glass,
    pills: &[Pill],
    hover: Option<usize>,
    a: &audio::Snapshot,
) {
    let mut music = MusicBarState::default();
    paint_with_music(c, s, g, pills, hover, None, None, a, &mut music);
}

#[allow(clippy::too_many_arguments)]
pub fn paint_with_music(
    c: &Canvas,
    s: &Value,
    g: &Glass,
    pills: &[Pill],
    hover: Option<usize>,
    active: Option<usize>,
    pressed: Option<usize>,
    a: &audio::Snapshot,
    music: &mut MusicBarState,
) {
    paint_with_music_batch(c, s, g, pills, hover, active, pressed, a, music, None);
}

#[allow(clippy::too_many_arguments)]
pub fn paint_with_music_batch(
    c: &Canvas,
    s: &Value,
    g: &Glass,
    pills: &[Pill],
    hover: Option<usize>,
    active: Option<usize>,
    pressed: Option<usize>,
    a: &audio::Snapshot,
    music: &mut MusicBarState,
    mut gpu_batch: Option<&mut Vec<crate::render_gpu::GlassBatchItem>>,
) {
    music.sync_album_accent(a);
    if !a.has_session || !pills.iter().any(|p| p.id == "music") {
        music.clear();
    }
    let glass = s.num("PillMaterial") >= 3;
    let liquid = s.num("PillMaterial") == 4;
    let bar_style = s.num("BarStyle").clamp(0, 3);
    let pill_h = pill_height(s);
    let y = ((c.h - pill_h) * 0.5).max(0.);
    let r = pill_radius(s, pill_h);

    let use_gpu_batch = gpu_batch.is_some();
    let mut draw_glass =
        |x: f32, y: f32, w: f32, h: f32, r: f32, gap: bool| -> Option<(bool, bool)> {
            if let Some(batch) = gpu_batch.as_deref_mut() {
                g.collect_batch_item(c, x, y, w, h, r, s, gap, batch)
            } else if gap {
                g.paint_gap(c, x, y, w, h, s).map(|d| (d, false))
            } else {
                g.paint_ex(c, x, y, w, h, r, s)
            }
        };

    // 顶栏背景条（仅在独立胶囊/多岛/长岛下绘制背景条；DComp 批量模式由 Pass 0 清屏色承担，确保位于玻璃胶囊下方）
    if bar_style != 3 {
        if glass && s.dec("GlassGapFill") > 0. {
            let _ = draw_glass(0., 0., c.w, c.h, 0., true);
        } else if !use_gpu_batch {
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
    }

    // 统一容器形态背景：1 分段多岛 / 2 悬浮长岛 / 3 贴边极简整条
    let mut zone_dark: [Option<(bool, bool)>; 3] = [None; 3];
    let mut bar_dark: Option<(bool, bool)> = None;
    let custom_border = !liquid || s.dec("BorderThickness") > 1.2;

    if bar_style == 1 {
        // 分段多岛：按左(0)/中(1)/右(2)三区各聚合成一座圆角玻璃大岛
        for zone in 0..3i32 {
            let mut min_x = f32::INFINITY;
            let mut max_r = f32::NEG_INFINITY;
            for p in pills.iter().filter(|p| p.zone == zone) {
                min_x = min_x.min(p.x);
                max_r = max_r.max(p.x + p.width);
            }
            if min_x.is_finite() && max_r > min_x {
                let ix = (min_x - 3.).max(2.);
                let iw = (max_r - min_x + 6.).min((c.w - ix - 2.).max(0.));
                if iw <= 0. {
                    continue;
                }
                if !use_gpu_batch {
                    c.shadow(ix, y, iw, pill_h, r, 1.5, c.dark);
                }
                let res = if glass {
                    draw_glass(ix, y, iw, pill_h, r, false)
                } else {
                    None
                };
                if let Some((d, hv)) = res {
                    if hv {
                        c.tint(ix, y, iw, pill_h, r, if d { 0x100f14 } else { 0xfaf7f2 }, 0.14);
                    }
                    zone_dark[zone as usize] = Some((d, hv));
                } else {
                    c.tint(
                        ix,
                        y,
                        iw,
                        pill_h,
                        r,
                        s.rgb("ThemeColor"),
                        s.dec("ThemeOpacity").max(0.05),
                    );
                }
                if s.yes("BorderEnabled") && custom_border {
                    c.border(
                        ix + 0.5,
                        y + 0.5,
                        iw - 1.,
                        pill_h - 1.,
                        (r - 0.5).max(0.),
                        s.rgb("BorderColor"),
                        s.dec("BorderOpacity"),
                        s.dec("BorderThickness").clamp(0., 4.),
                    );
                }
            }
        }
    } else if bar_style == 2 && !pills.is_empty() {
        // 悬浮长岛：整条顶栏合为悬浮圆角长岛
        let min_x = pills.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_r = pills
            .iter()
            .map(|p| p.x + p.width)
            .fold(f32::NEG_INFINITY, f32::max);
        let ix = (min_x - 5.).max(4.);
        let iw = (max_r - min_x + 10.).min((c.w - ix - 4.).max(0.));
        if iw > 0. {
        if !use_gpu_batch {
            c.shadow(ix, y, iw, pill_h, r, 1.8, c.dark);
        }
        bar_dark = if glass {
            draw_glass(ix, y, iw, pill_h, r, false)
        } else {
            None
        };
        if let Some((d, hv)) = bar_dark {
            if hv {
                c.tint(ix, y, iw, pill_h, r, if d { 0x100f14 } else { 0xfaf7f2 }, 0.14);
            }
        } else {
            c.tint(
                ix,
                y,
                iw,
                pill_h,
                r,
                s.rgb("ThemeColor"),
                s.dec("ThemeOpacity").max(0.05),
            );
        }
        if s.yes("BorderEnabled") && custom_border {
            c.border(
                ix + 0.5,
                y + 0.5,
                iw - 1.,
                pill_h - 1.,
                (r - 0.5).max(0.),
                s.rgb("BorderColor"),
                s.dec("BorderOpacity"),
                s.dec("BorderThickness").clamp(0., 4.),
            );
        }
        }
    } else if bar_style == 3 {
        // 贴边极简整条：顶部零边距贴合 + 花壁纸护底 + 1px 底边精致分隔线
        bar_dark = if glass {
            draw_glass(0., 0., c.w, c.h, 0., false)
        } else {
            None
        };
        if let Some((d, hv)) = bar_dark {
            if hv {
                c.tint(0., 0., c.w, c.h, 0., if d { 0x100f14 } else { 0xfaf7f2 }, 0.14);
            }
        } else {
            c.tint(
                0.,
                0.,
                c.w,
                c.h,
                0.,
                s.rgb("ThemeColor"),
                s.dec("ThemeOpacity").max(0.18),
            );
        }
        let line_color = if bar_dark.map_or(c.dark, |(d, _)| d) {
            0xffffff
        } else {
            0x000000
        };
        let px = 1. / c.dpi.max(0.5);
        c.tint(0., c.h - px, c.w, px, 0., line_color, 0.14);
    }

    for (i, p) in pills.iter().enumerate() {
        let x = p.x;
        let w = p.width;
        let (dark, high_var) = if bar_style == 0 {
            // 独立胶囊：底部极克制接触微影，拉开与壁纸的纵深层次。
            if !use_gpu_batch && (!glass || s.dec("GlassGapFill") <= 0.) {
                c.tint(x + 1., y + 1.5, w - 2., pill_h, r, 0x050408, 0.16);
            }
            if glass {
                match draw_glass(x, y, w, pill_h, r, false) {
                    Some((d, hv)) => (Some(d), hv),
                    None => (None, false),
                }
            } else {
                (None, false)
            }
        } else if bar_style == 1 {
            match zone_dark[p.zone.clamp(0, 2) as usize] {
                Some((d, hv)) => (Some(d), hv),
                None => (None, false),
            }
        } else {
            match bar_dark {
                Some((d, hv)) => (Some(d), hv),
                None => (None, false),
            }
        };
        // 独立胶囊模式的高方差花壁纸护底 + 纯色降级底色 + 描边
        if bar_style == 0 {
            if high_var && dark.is_some() {
                let guard = if dark.unwrap_or(true) {
                    0x100f14
                } else {
                    0xfaf7f2
                };
                c.tint(x, y, w, pill_h, r, guard, 0.14);
            }
            if dark.is_none() {
                c.tint(
                    x,
                    y,
                    w,
                    pill_h,
                    r,
                    s.rgb("ThemeColor"),
                    s.dec("ThemeOpacity").max(0.05),
                );
            }
            if s.yes("BorderEnabled") && custom_border {
                c.border(
                    x + 0.5,
                    y + 0.5,
                    w - 1.,
                    pill_h - 1.,
                    (r - 0.5).max(0.),
                    s.rgb("BorderColor"),
                    s.dec("BorderOpacity"),
                    s.dec("BorderThickness").clamp(0., 4.),
                )
            }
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
        let is_active = active == Some(i) && p.id != "spectrum";
        let is_pressed = pressed == Some(i) && p.id != "spectrum";
        let inset = if bar_style == 0 { 0. } else { 2. };
        let hi_y = y + inset;
        let hi_h = (pill_h - inset * 2.).max(20.);
        let hi_r = if bar_style == 0 {
            r
        } else {
            (r - 4.).clamp(6., 12.)
        };
        if is_pressed {
            c.tint(x, hi_y, w, hi_h, hi_r, fg, 0.22);
        } else if is_active {
            c.tint(x, hi_y, w, hi_h, hi_r, c.accent, 0.18);
            c.border(
                x + 0.75,
                hi_y + 0.75,
                w - 1.5,
                hi_h - 1.5,
                (hi_r - 0.75).max(4.),
                c.accent,
                0.72,
                1.2,
            );
            // 音乐胶囊正在展示底边播放进度条时跳过短横条，避免两者重叠打架
            let music_has_progress = p.id == "music" && a.has_session && a.duration > 0.5;
            if !music_has_progress {
                let dot_w = (w * 0.32).clamp(10., 22.);
                c.tint(
                    x + (w - dot_w) * 0.5,
                    y + pill_h - 3.5,
                    dot_w,
                    2.2,
                    1.1,
                    c.accent,
                    0.95,
                );
            }
        } else if hover == Some(i) && p.id != "spectrum" {
            c.tint(x, hi_y, w, hi_h, hi_r, fg, 0.14)
        }
        match p.id {
            "settings" => c.snow(x + w * 0.5, y + pill_h * 0.5, 10., fg),
            "power" | "thispc" | "recycle" => c.icon(p.symbol(), x, y, w, pill_h, 17., fg),
            "spectrum" => {
                let style = s.num("SpectrumStyle").clamp(0, 3);
                let base_x = x + (w - 93.2) * 0.5;
                // 播放音乐且有专辑封面时，音频频谱使用预同步的专辑主色呈现零滞后联动
                let spec_col = if a.playing
                    && let Some(acc) = music.accent_color
                {
                    crate::draw::mix(fg, acc, 0.58)
                } else {
                    fg
                };
                match style {
                    // 1: 镜像对称波峰
                    1 => {
                        let mid_y = y + pill_h * 0.5;
                        for (i, b) in a.bands.iter().enumerate() {
                            let v = b.clamp(0., 1.);
                            let hh = 1.2 + 10.2 * v;
                            c.tint(
                                base_x + i as f32 * 6.,
                                mid_y - hh,
                                3.2,
                                hh * 2.,
                                1.6,
                                spec_col,
                                0.42 + 0.58 * v,
                            );
                        }
                    }
                    // 2: 丝滑贝塞尔波浪（栈数组零堆分配）
                    2 => {
                        let mut pts = [(0f32, 0f32); 16];
                        let n = a.bands.len().min(16);
                        for (i, b) in a.bands.iter().take(n).enumerate() {
                            let v = b.clamp(0., 1.);
                            pts[i] = (base_x + 1.6 + i as f32 * 6., y + pill_h - 9. - 18. * v);
                        }
                        c.draw_area_curve(&pts[..n], y + 6., y + pill_h - 8., spec_col, 0.28, 1.8);
                    }
                    // 3: 极简点阵
                    3 => {
                        for (i, b) in a.bands.iter().enumerate() {
                            let v = b.clamp(0., 1.);
                            let dots = (1. + v * 4.5).round() as usize;
                            for d in 0..dots.min(5) {
                                c.tint(
                                    base_x + i as f32 * 6.,
                                    y + pill_h - 11. - d as f32 * 4.0,
                                    3.2,
                                    2.8,
                                    1.4,
                                    spec_col,
                                    0.35 + 0.65 * (d as f32 + 1.) / 5.,
                                );
                            }
                        }
                    }
                    // 0: 经典柱状
                    _ => {
                        for (i, b) in a.bands.iter().enumerate() {
                            let v = b.clamp(0., 1.);
                            let h = 1.6 + 18.4 * v;
                            c.tint(
                                base_x + i as f32 * 6.,
                                y + pill_h - 9. - h,
                                3.2,
                                h,
                                1.5,
                                spec_col,
                                0.4 + 0.6 * v,
                            );
                        }
                    }
                }
            }
            "music" if !a.has_session => {
                c.icon(p.symbol(), x + 12., y, 26., pill_h, 16., fg);
                c.text(
                    &p.name,
                    x + MEDIA_LEFT,
                    y,
                    w - MEDIA_PADDING,
                    pill_h,
                    MEDIA_FONT_SIZE,
                    fg,
                    false,
                );
            }
            "music" => {
                let cached = (music.accent_thumb.as_slice(), music.accent_thumb_id);
                let accent_color = music.accent_color.unwrap_or(0xffb995);
                let playback = music.inner.get_or_insert_with(|| NowPlaying {
                    current: Song::new(c, p, a, cached),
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
                    y,
                    pill_h,
                    a,
                    Duration::from_millis(s.num("AnimationDurationMs").clamp(0, 1200) as u64),
                    cached,
                    accent_color,
                );
            }
            "volume" | "battery" => {
                let text_w = c.measure_num(&p.name, 13.).ceil() + 1.;
                let left = x + (w - 18. - 6. - text_w) * 0.5;
                c.icon(
                    if p.id == "volume" {
                        volume_glyph(a)
                    } else {
                        p.symbol()
                    },
                    left,
                    y,
                    18.,
                    pill_h,
                    18.,
                    fg,
                );
                c.center_num(&p.name, left + 24., y, text_w, pill_h, 13., fg, false)
            }
            "folders" | "favorites" => {
                c.icon(p.symbol(), x + 7., y, 26., pill_h, 16., fg);
                c.text(
                    &p.name,
                    x + 36.,
                    y,
                    w - 44.,
                    pill_h,
                    label_size(p.id),
                    fg,
                    false,
                )
            }
            "clock" | "cpu" | "gpu" | "memory" | "network" | "performance" => c.center_num(
                &p.name,
                x + 5.,
                y,
                w - 10.,
                pill_h,
                label_size(p.id),
                fg,
                false,
            ),
            _ if p.name.is_empty() => c.icon(p.symbol(), x, y, w, pill_h, 18., fg),
            _ => c.center(
                &p.name,
                x + 5.,
                y,
                w - 10.,
                pill_h,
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
        let cover = audio::Cover::new(2, 3, vec![255; 24]);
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
    #[test]
    fn marquee_fade_preserves_transparent_glass_backdrop() {
        for dpi in [1.0f32, 1.5] {
            let w_px = (320. * dpi).round() as i32;
            let h_px = (46. * dpi).round() as i32;
            let canvas = Canvas::new(w_px, h_px, dpi).unwrap();
            let audio = audio::Snapshot {
                has_session: true,
                playing: true,
                track: 1,
                title: "丑橘 - 夜踊Yoodori/洛天依Official 用于校验跑马灯透明羽化的超长歌名".into(),
                ..Default::default()
            };
            let p = Pill {
                id: "music",
                name: audio.title.clone(),
                path: String::new(),
                x: 20.,
                width: MEDIA_MAX_WIDTH,
                zone: 2,
                keep: false,
            };
            let mut song = Song::new(&canvas, &p, &audio, (&[], 0));
            song.offset = 30.0;
            canvas.start();
            song.draw(&canvas, &p, 0xffffff, 4., 38., 0., true);
            canvas.end().unwrap();
            let bytes = canvas.dib.bytes();
            let stride = w_px as usize;
            let left_px = ((p.x + MEDIA_LEFT) * dpi).floor() as usize;
            let right_px = ((p.x + p.width - 13.) * dpi).ceil() as usize;
            // 文字上下方的空白玻璃区域（y=7 和 y=38 DIP）必须保持完全透明，严禁残留矩形遮罩色块。
            for dip_y in [7.0f32, 38.0] {
                let py = (dip_y * dpi).round() as usize;
                for px in left_px..right_px {
                    let a = bytes[(py * stride + px) * 4 + 3];
                    assert_eq!(
                        a, 0,
                        "dpi={dpi} y={dip_y} x={px} 处残留非零遮罩像素 alpha={a}"
                    );
                }
            }
            // 文字中线仍需正常绘制高不透明度字形。
            let mid_y = (23.0 * dpi).round() as usize;
            let mid_left = ((p.x + MEDIA_LEFT + 20.) * dpi).round() as usize;
            let mid_right = ((p.x + p.width - 33.) * dpi).round() as usize;
            let max_alpha = (mid_left..mid_right)
                .map(|px| bytes[(mid_y * stride + px) * 4 + 3])
                .max()
                .unwrap_or(0);
            assert!(max_alpha >= 200, "dpi={dpi} 文字主体应清晰可见: max_alpha={max_alpha}");
        }
    }
    #[test]
    fn show_folders_toggle_shows_compact_entry_when_empty_and_hides_when_disabled() {
        let canvas = Canvas::new(1280, 46, 1.).unwrap();
        let mut s = serde_json::json!({"ShowFolders": true});
        crate::config::normalize(&mut s, std::path::Path::new(r"C:\test"));
        let pills = build_with_widgets(
            &canvas,
            &s,
            &[],
            &audio::Snapshot::default(),
            &metrics::Snapshot::default(),
            &clock::Clock::default(),
            &[],
            true,
        );
        let entry = pills
            .iter()
            .find(|p| p.id == "folders")
            .expect("目录为空且 ShowFolders=true 时应显示紧凑小文件夹入口");
        assert_eq!(entry.name, "小文件夹");
        assert!(entry.path.is_empty());

        s["ShowFolders"] = false.into();
        let off = build_with_widgets(
            &canvas,
            &s,
            &[],
            &audio::Snapshot::default(),
            &metrics::Snapshot::default(),
            &clock::Clock::default(),
            &[],
            true,
        );
        assert!(
            !off.iter().any(|p| p.id == "folders"),
            "ShowFolders=false 时必须隐藏小文件夹入口"
        );

        s["ShowFolders"] = true.into();
        let real = build_with_widgets(
            &canvas,
            &s,
            &[r"C:\test\软件".into()],
            &audio::Snapshot::default(),
            &metrics::Snapshot::default(),
            &clock::Clock::default(),
            &[],
            true,
        );
        let folder_pills: Vec<_> = real.iter().filter(|p| p.id == "folders").collect();
        assert_eq!(folder_pills.len(), 1);
        assert_eq!(folder_pills[0].name, "软件");
        assert_eq!(folder_pills[0].path, r"C:\test\软件");
    }
}
