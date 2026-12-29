//! Direct2D 软件目标直接写入预乘 BGRA 位图。分层窗口使用真实像素的 alpha 做命中测试。
//! 画布、画笔及 DirectWrite 格式在同一窗口的各帧之间复用。
#![allow(clippy::too_many_arguments)]
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
pub mod perf {
    use super::{AtomicU64, Ordering};
    pub static BITMAP_CREATES: AtomicU64 = AtomicU64::new(0);
    pub static BITMAP_HITS: AtomicU64 = AtomicU64::new(0);
    pub static ULW_FULL: AtomicU64 = AtomicU64::new(0);
    pub static ULW_REPOS: AtomicU64 = AtomicU64::new(0);
    pub static LAYOUT_CREATES: AtomicU64 = AtomicU64::new(0);
    pub static BAR_PAINTS: AtomicU64 = AtomicU64::new(0);
    pub static WALLPAPER_DECODES: AtomicU64 = AtomicU64::new(0);

    pub fn reset() {
        for c in [
            &BITMAP_CREATES,
            &BITMAP_HITS,
            &ULW_FULL,
            &ULW_REPOS,
            &LAYOUT_CREATES,
            &BAR_PAINTS,
            &WALLPAPER_DECODES,
        ] {
            c.store(0, Ordering::Relaxed);
        }
    }
}

static NEXT_BITMAP_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_bitmap_id() -> u64 {
    NEXT_BITMAP_ID.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static SHARED_FACTORIES: RefCell<Option<(ID2D1Factory, IDWriteFactory)>> = const { RefCell::new(None) };
}

pub fn dominant_color(bgra: &[u8], w: u32, h: u32) -> u32 {
    if w == 0 || h == 0 || bgra.len() < (w as usize * h as usize * 4) {
        return 0xffb995;
    }
    let step_x = (w / 8).max(1) as usize;
    let step_y = (h / 8).max(1) as usize;
    let (mut sr, mut sg, mut sb, mut sw) = (0f64, 0f64, 0f64, 0f64);
    for y in (0..h as usize).step_by(step_y) {
        for x in (0..w as usize).step_by(step_x) {
            let i = (y * w as usize + x) * 4;
            let a = bgra[i + 3];
            if a < 128 {
                continue;
            }
            let r = bgra[i + 2] as f64;
            let g = bgra[i + 1] as f64;
            let b = bgra[i] as f64;
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let sat = if max > 1. { (max - min) / max } else { 0. };
            let luma = (0.299 * r + 0.587 * g + 0.114 * b) / 255.;
            // 偏向高饱和且中等明度的颜色，避免选到纯黑或纯白背景。
            let mid = 1. - (luma - 0.52).abs() * 1.4;
            let weight = (0.15 + sat * 2.2) * mid.clamp(0.1, 1.);
            sr += r * weight;
            sg += g * weight;
            sb += b * weight;
            sw += weight;
        }
    }
    if sw <= 0.01 {
        return 0xffb995;
    }
    let r = (sr / sw).clamp(0., 255.).round() as u32;
    let g = (sg / sw).clamp(0., 255.).round() as u32;
    let b = (sb / sw).clamp(0., 255.).round() as u32;
    (r << 16) | (g << 8) | b
}

pub fn has_font(write: &IDWriteFactory, family: &str) -> bool {
    unsafe {
        let mut coll = None;
        if write.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else { return false };
        let mut index = 0u32;
        let mut exists = windows_core::BOOL(0);
        coll.FindFamilyName(&windows_core::HSTRING::from(family), &mut index, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

fn icon_font_name(write: &IDWriteFactory) -> &'static str {
    static FLUENT: OnceLock<bool> = OnceLock::new();
    if *FLUENT.get_or_init(|| has_font(write, "Segoe Fluent Icons")) {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

pub fn available_ui_fonts() -> Vec<String> {
    let Ok((_, write)) = shared_factories() else {
        return vec!["Microsoft YaHei UI".into()];
    };
    let candidates = [
        "Microsoft YaHei UI",
        "Segoe UI Variable Text",
        "Segoe UI",
        "HarmonyOS Sans SC",
        "MiSans",
        "PingFang SC",
        "Source Han Sans SC",
        "Noto Sans SC",
    ];
    let mut out: Vec<String> = candidates
        .iter()
        .filter(|name| has_font(&write, name))
        .map(|s| (*s).to_owned())
        .collect();
    if out.is_empty() {
        out.push("Microsoft YaHei UI".into());
    }
    out
}

pub fn shutdown() {
    SHARED_FACTORIES.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn shared_factories() -> Result<(ID2D1Factory, IDWriteFactory)> {
    SHARED_FACTORIES.with(|slot| {
        if let Some(pair) = slot.borrow().as_ref() {
            return Ok(pair.clone());
        }
        let d2d: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        *slot.borrow_mut() = Some((d2d.clone(), dwrite.clone()));
        Ok((d2d, dwrite))
    })
}
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Result, w},
};
use windows_numerics::{Matrix3x2, Vector2};
pub fn mix(a: u32, b: u32, f: f32) -> u32 {
    let channel = |i: u32| {
        let x = ((a >> i) & 255) as f32;
        let y = ((b >> i) & 255) as f32;
        ((x + (y - x) * f.clamp(0., 1.)).round() as u32) << i
    };
    channel(16) | channel(8) | channel(0)
}
fn color(c: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (c >> 16 & 255) as f32 / 255.,
        g: (c >> 8 & 255) as f32 / 255.,
        b: (c & 255) as f32 / 255.,
        a,
    }
}
fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
const FORMAT: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT {
    format: DXGI_FORMAT_B8G8R8A8_UNORM,
    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
};
pub struct Dib {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    ptr: *mut u8,
    pub size: SIZE,
}
impl Dib {
    pub fn new(cx: i32, cy: i32) -> Result<Self> {
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: cx,
                    biHeight: -cy,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut ptr, None, 0)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bmp.into());
                return Err(windows::Win32::Foundation::E_FAIL.into());
            }
            let old = SelectObject(dc, bmp.into());
            Ok(Self {
                dc,
                bmp,
                old,
                ptr: ptr.cast(),
                size: SIZE { cx, cy },
            })
        }
    }
    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, (self.size.cx * self.size.cy * 4) as usize) }
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
// 文字测量与绘制使用相同比例，图标字形保留原尺寸。
const TEXT_SCALE: f32 = 0.98;
// (size_bits, weight: 400|500|600|700, center, icon, tabular)
type Font = (u32, u16, bool, bool, bool);

fn layout_hash(key: Font, wb: u32, hb: u32, wrap: bool, s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x100000001b3);
    };
    mix(((key.0 as u64) << 16) | key.1 as u64);
    mix(((key.2 as u64) << 3)
        | ((key.3 as u64) << 2)
        | ((key.4 as u64) << 1)
        | (wrap as u64));
    mix(((wb as u64) << 32) | hb as u64);
    for &b in s.as_bytes() {
        mix(b as u64);
    }
    h
}

struct LayoutEntry {
    key: Font,
    wb: u32,
    hb: u32,
    wrap: bool,
    text: Box<str>,
    layout: IDWriteTextLayout,
    tick: u64,
}

#[derive(Default)]
struct LayoutCache {
    entries: HashMap<u64, LayoutEntry>,
    tick: u64,
}

impl LayoutCache {
    fn get(&mut self, hash: u64, key: Font, wb: u32, hb: u32, wrap: bool, s: &str) -> Option<IDWriteTextLayout> {
        let entry = self.entries.get_mut(&hash)?;
        if entry.key == key
            && entry.wb == wb
            && entry.hb == hb
            && entry.wrap == wrap
            && entry.text.as_ref() == s
        {
            self.tick = self.tick.wrapping_add(1);
            entry.tick = self.tick;
            return Some(entry.layout.clone());
        }
        None
    }

    fn insert(
        &mut self,
        hash: u64,
        key: Font,
        wb: u32,
        hb: u32,
        wrap: bool,
        s: &str,
        layout: IDWriteTextLayout,
    ) {
        const CAP: usize = 512;
        if self.entries.len() >= CAP && !self.entries.contains_key(&hash) {
            // 淘汰最久未使用的 1/3 条目，避免 256 项雪崩清空导致静态文字重排。
            let mut ticks: Vec<u64> = self.entries.values().map(|e| e.tick).collect();
            let split = ticks.len() / 3;
            let (_, threshold, _) = ticks.select_nth_unstable(split);
            let cutoff = *threshold;
            self.entries.retain(|_, e| e.tick > cutoff);
        }
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(
            hash,
            LayoutEntry {
                key,
                wb,
                hb,
                wrap,
                text: s.into(),
                layout,
                tick: self.tick,
            },
        );
    }
}

struct BitmapEntry {
    width: u32,
    height: u32,
    ver: u64,
    tick: u64,
    bitmap: ID2D1Bitmap,
}

#[derive(Default)]
struct BitmapCache {
    entries: HashMap<u64, BitmapEntry>,
    tick: u64,
}

impl BitmapCache {
    fn fetch(
        &mut self,
        rt: &ID2D1DCRenderTarget,
        id: u64,
        ver: u64,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Option<ID2D1Bitmap> {
        const CAP: usize = 192;
        if let Some(entry) = self.entries.get_mut(&id)
            && entry.width == width
            && entry.height == height
        {
            self.tick = self.tick.wrapping_add(1);
            entry.tick = self.tick;
            if entry.ver != ver {
                let copy_ok = unsafe {
                    entry
                        .bitmap
                        .CopyFromMemory(None, bytes.as_ptr().cast(), width * 4)
                        .is_ok()
                };
                if !copy_ok {
                    // 复制失败则移除损坏条目并落入重建路径
                    self.entries.remove(&id);
                } else {
                    entry.ver = ver;
                    perf::BITMAP_HITS.fetch_add(1, Ordering::Relaxed);
                    return Some(entry.bitmap.clone());
                }
            } else {
                perf::BITMAP_HITS.fetch_add(1, Ordering::Relaxed);
                return Some(entry.bitmap.clone());
            }
        }
        if self.entries.len() >= CAP && !self.entries.contains_key(&id) {
            let mut ticks: Vec<u64> = self.entries.values().map(|e| e.tick).collect();
            let split = ticks.len() / 4;
            let (_, threshold, _) = ticks.select_nth_unstable(split);
            let cutoff = *threshold;
            self.entries.retain(|_, e| e.tick > cutoff);
        }
        perf::BITMAP_CREATES.fetch_add(1, Ordering::Relaxed);
        let bitmap = unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bytes.as_ptr().cast()),
                width * 4,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: FORMAT,
                    dpiX: 96.,
                    dpiY: 96.,
                },
            )
            .ok()?
        };
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(
            id,
            BitmapEntry {
                width,
                height,
                ver,
                tick: self.tick,
                bitmap: bitmap.clone(),
            },
        );
        Some(bitmap)
    }
}

pub struct Canvas {
    pub w: f32,
    pub h: f32,
    pub dpi: f32,
    pub fg: u32,
    pub sub: u32,
    pub bg: u32,
    pub card: u32,
    pub accent: u32,
    pub line: u32,
    pub dark: bool,
    pub dib: Dib,
    factory: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    write: IDWriteFactory,
    brush: ID2D1SolidColorBrush,
    round_stroke: Option<ID2D1StrokeStyle>,
    tabular_typo: Option<IDWriteTypography>,
    ui_font: String,
    formats: RefCell<HashMap<Font, IDWriteTextFormat>>,
    layouts: RefCell<LayoutCache>,
    bitmaps: RefCell<BitmapCache>,
    presented: Cell<bool>,
    pub acrylic: bool,
}
impl Canvas {
    pub fn new(width: i32, height: i32, dpi: f32) -> Result<Self> {
        unsafe {
            let dib = Dib::new(width, height)?;
            let (factory, write) = shared_factories()?;
            let rt = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: FORMAT,
                dpiX: 96. * dpi,
                dpiY: 96. * dpi,
                ..Default::default()
            })?;
            rt.BindDC(
                dib.dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            rt.SetDpi(96. * dpi, 96. * dpi);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&color(0, 1.), None)?;
            let round_stroke = factory
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        ..Default::default()
                    },
                    None,
                )
                .ok();
            let tabular_typo = write.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            });
            let mut c = Self {
                w: width as f32 / dpi,
                h: height as f32 / dpi,
                dpi,
                fg: 0,
                sub: 0,
                bg: 0,
                card: 0,
                accent: 0,
                line: 0,
                dark: true,
                dib,
                factory,
                rt,
                write,
                brush,
                round_stroke,
                tabular_typo,
                ui_font: "Microsoft YaHei UI".into(),
                formats: Default::default(),
                layouts: Default::default(),
                bitmaps: Default::default(),
                presented: Cell::new(false),
                acrylic: false,
            };
            c.theme(true);
            Ok(c)
        }
    }
}

/// 6 套内置主题预设元数据：(名称, 简述)
pub const THEME_PRESETS: [(&str, &str); 6] = [
    ("暖雪陶土", "经典温暖陶土与奶白纸感"),
    ("极光冰川", "清冷冰蓝与高通透雾感"),
    ("深邃玄墨", "高对比纯黑 OLED 极简风"),
    ("森野抹茶", "自然松绿与温和低疲劳配色"),
    ("暮紫星云", "柔雾紫罗兰与星夜氛围"),
    ("Fluent 原生", "契合 Windows 11 原生中性灰蓝"),
];

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: u32,
    pub card: u32,
    pub fg: u32,
    pub sub: u32,
    pub accent: u32,
    pub line: u32,
}

impl Palette {
    pub fn preset(id: i32, dark: bool) -> Self {
        let (bg, card, fg, sub, accent, line) = match (id, dark) {
            // 1 极光冰川
            (1, true) => (0x141b24, 0x1e2936, 0xf2f8ff, 0x9fb3c8, 0x7dd3fc, 0x2d3f52),
            (1, false) => (0xf2f7fb, 0xffffff, 0x172536, 0x5c7188, 0x0284c7, 0xd8e6f2),
            // 2 深邃玄墨 (OLED)
            (2, true) => (0x0c0c0f, 0x17171c, 0xfafafa, 0x9a9aa6, 0xe4e4ef, 0x2a2a33),
            (2, false) => (0xf5f5f7, 0xffffff, 0x18181b, 0x62626e, 0x27272a, 0xe0e0e6),
            // 3 森野抹茶
            (3, true) => (0x161d19, 0x212c26, 0xf4faf5, 0xa7b9ad, 0x86efac, 0x314038),
            (3, false) => (0xf4f8f4, 0xffffff, 0x1d2b22, 0x5e7265, 0x2d7a4f, 0xdce7df),
            // 4 暮紫星云
            (4, true) => (0x1a1724, 0x262134, 0xf8f4ff, 0xb5acc9, 0xc4b5fd, 0x3a324d),
            (4, false) => (0xf7f5fc, 0xffffff, 0x271e38, 0x6d6185, 0x7c3aed, 0xe5def4),
            // 5 Fluent 原生
            (5, true) => (0x202020, 0x2c2c2c, 0xffffff, 0xb8b8b8, 0x60cdff, 0x3d3d3d),
            (5, false) => (0xf3f3f3, 0xffffff, 0x1a1a1a, 0x606060, 0x0067c0, 0xe2e2e2),
            // 0 暖雪陶土（默认经典）
            (_, true) => (0x1d1d21, 0x2a292e, 0xfff9f4, 0xbfb9b9, 0xffb995, 0x413d42),
            (_, false) => (0xf8f6f4, 0xffffff, 0x302928, 0x746a68, 0xa74622, 0xeae2de),
        };
        Self {
            dark,
            bg,
            card,
            fg,
            sub,
            accent,
            line,
        }
    }
}

/// 计算两个 24-bit RGB 颜色的 WCAG 2.1 对比度比值（1.0 ..= 21.0）。
pub fn wcag_contrast(c1: u32, c2: u32) -> f32 {
    fn rel_luma(rgb: u32) -> f32 {
        let lin = |ch: u32| {
            let v = (ch & 255) as f32 / 255.;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgb >> 16) + 0.7152 * lin(rgb >> 8) + 0.0722 * lin(rgb)
    }
    let l1 = rel_luma(c1);
    let l2 = rel_luma(c2);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// 将 HSV (`h` ∈ [0,360), `s` ∈ [0,1], `v` ∈ [0,1]) 转为 24-bit RGB。
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.);
    let s = s.clamp(0., 1.);
    let v = v.clamp(0., 1.);
    let c = v * s;
    let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.).floor() as i32 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let u = |f: f32| ((f + m) * 255.).round().clamp(0., 255.) as u32;
    (u(r) << 16) | (u(g) << 8) | u(b)
}

/// 将 24-bit RGB 转为 HSV `(h ∈ [0,360), s ∈ [0,1], v ∈ [0,1])`。
pub fn rgb_to_hsv(rgb: u32) -> (f32, f32, f32) {
    let r = ((rgb >> 16) & 255) as f32 / 255.;
    let g = ((rgb >> 8) & 255) as f32 / 255.;
    let b = (rgb & 255) as f32 / 255.;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-5 {
        0.
    } else if (max - r).abs() < 1e-5 {
        60. * (((g - b) / d).rem_euclid(6.))
    } else if (max - g).abs() < 1e-5 {
        60. * (((b - r) / d) + 2.)
    } else {
        60. * (((r - g) / d) + 4.)
    };
    let s = if max < 1e-5 { 0. } else { d / max };
    (h, s, max)
}

/// 按目标深浅模式对动态强调色（系统色 / 壁纸色）做 WCAG AA 亮度校准，保证文本与按钮高对比可读。
pub fn calibrate_accent(rgb: u32, dark: bool) -> u32 {
    let mut r = ((rgb >> 16) & 255) as f32 / 255.;
    let mut g = ((rgb >> 8) & 255) as f32 / 255.;
    let mut b = (rgb & 255) as f32 / 255.;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if dark && luma < 0.56 {
        let boost = ((0.56 - luma) / (1. - luma).max(0.05)).clamp(0., 0.78);
        r += (1. - r) * boost;
        g += (1. - g) * boost;
        b += (1. - b) * boost;
    } else if !dark && luma > 0.44 {
        let factor = (0.42 / luma.max(0.05)).clamp(0.32, 0.92);
        r *= factor;
        g *= factor;
        b *= factor;
    }
    (((r * 255.).round().clamp(0., 255.) as u32) << 16)
        | (((g * 255.).round().clamp(0., 255.) as u32) << 8)
        | ((b * 255.).round().clamp(0., 255.) as u32)
}

impl Canvas {
    pub fn set_font(&mut self, family: &str) {
        let next = if family.is_empty() {
            "Microsoft YaHei UI"
        } else {
            family
        };
        if self.ui_font != next {
            self.ui_font = next.to_owned();
            self.formats.borrow_mut().clear();
            self.layouts.borrow_mut().entries.clear();
        }
    }
    pub fn theme(&mut self, dark: bool) {
        self.apply_palette(Palette::preset(0, dark));
    }
    pub fn apply_palette(&mut self, p: Palette) {
        self.dark = p.dark;
        self.bg = p.bg;
        self.card = p.card;
        self.fg = p.fg;
        self.sub = p.sub;
        self.accent = p.accent;
        self.line = p.line;
    }
    pub fn apply_theme_params(
        &mut self,
        dark: bool,
        preset: i32,
        dynamic_accent: Option<u32>,
        font: &str,
    ) {
        let mut p = Palette::preset(preset, dark);
        if let Some(rgb) = dynamic_accent {
            p.accent = calibrate_accent(rgb, dark);
        }
        self.apply_palette(p);
        self.set_font(font);
    }
    #[allow(dead_code)]
    pub fn snap(&self, v: f32) -> f32 {
        (v * self.dpi).round() / self.dpi
    }
    #[allow(dead_code)]
    pub fn snap_half(&self, v: f32) -> f32 {
        ((v * self.dpi).round() + 0.5) / self.dpi
    }
    pub fn start(&self) {
        unsafe {
            self.rt.BeginDraw();
            self.offset(0., 0.);
            self.rt.Clear(None)
        }
    }
    pub fn end(&self) -> Result<()> {
        unsafe { self.rt.EndDraw(None, None) }
    }
    pub fn present(&self, hwnd: HWND, p: POINT, alpha: u8) -> Result<()> {
        perf::ULW_FULL.fetch_add(1, Ordering::Relaxed);
        self.presented.set(true);
        unsafe {
            let blend = BLENDFUNCTION {
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&p),
                Some(&self.dib.size),
                Some(self.dib.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
    /// 纯位移与整体透明度过渡（零 DIB 像素上传）。若画布尚未提交过像素，自动回退到完整提交。
    pub fn reposition(&self, hwnd: HWND, p: POINT, alpha: u8) -> Result<()> {
        if !self.presented.get() {
            return self.present(hwnd, p, alpha);
        }
        perf::ULW_REPOS.fetch_add(1, Ordering::Relaxed);
        unsafe {
            let blend = BLENDFUNCTION {
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&p),
                None,
                None,
                None,
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
    pub fn offset(&self, x: f32, y: f32) {
        unsafe {
            self.rt.SetTransform(&Matrix3x2 {
                M11: 1.,
                M22: 1.,
                M31: x,
                M32: y,
                ..Default::default()
            })
        }
    }
    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            self.rt
                .PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_ALIASED)
        }
    }
    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() }
    }
    pub fn push_rounded_clip(&self, x: f32, y: f32, w: f32, h: f32, r: f32) -> bool {
        unsafe {
            let Ok(geom) = self.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: rect(x, y, w, h),
                radiusX: r,
                radiusY: r,
            }) else {
                return false;
            };
            let params = D2D1_LAYER_PARAMETERS {
                contentBounds: rect(x, y, w, h),
                geometricMask: std::mem::ManuallyDrop::new(Some(geom.into())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            self.rt.PushLayer(&params, None);
            let mut params = params;
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
            std::mem::ManuallyDrop::drop(&mut params.opacityBrush);
            true
        }
    }
    pub fn pop_rounded_clip(&self) {
        unsafe { self.rt.PopLayer() }
    }
    /// 开启水平两侧透明度羽化层（通过 `opacityBrush` 仅衰减层内前景文字自身 alpha，不在透明玻璃上绘制矩形色块）。
    pub fn push_horizontal_fade_layer(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        left_fade: f32,
        right_fade: f32,
    ) -> bool {
        let lf = left_fade.clamp(0., w * 0.49);
        let rf = right_fade.clamp(0., w * 0.49);
        if w <= 0. || h <= 0. || (lf <= 0.01 && rf <= 0.01) {
            return false;
        }
        let mut stops = [D2D1_GRADIENT_STOP::default(); 4];
        let mut n = 0usize;
        if lf > 0.01 {
            stops[n] = D2D1_GRADIENT_STOP {
                position: 0.,
                color: color(0xffffff, 0.),
            };
            n += 1;
            stops[n] = D2D1_GRADIENT_STOP {
                position: (lf / w).clamp(0.001, 0.49),
                color: color(0xffffff, 1.),
            };
            n += 1;
        } else {
            stops[n] = D2D1_GRADIENT_STOP {
                position: 0.,
                color: color(0xffffff, 1.),
            };
            n += 1;
        }
        if rf > 0.01 {
            stops[n] = D2D1_GRADIENT_STOP {
                position: (1. - rf / w).clamp(0.51, 0.999),
                color: color(0xffffff, 1.),
            };
            n += 1;
            stops[n] = D2D1_GRADIENT_STOP {
                position: 1.,
                color: color(0xffffff, 0.),
            };
            n += 1;
        } else {
            stops[n] = D2D1_GRADIENT_STOP {
                position: 1.,
                color: color(0xffffff, 1.),
            };
            n += 1;
        }
        unsafe {
            let Ok(coll) = self.rt.CreateGradientStopCollection(
                &stops[..n],
                D2D1_GAMMA_1_0,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                return false;
            };
            let Ok(brush) = self.rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { X: x, Y: y },
                    endPoint: Vector2 { X: x + w, Y: y },
                },
                None,
                &coll,
            ) else {
                return false;
            };
            let params = D2D1_LAYER_PARAMETERS {
                contentBounds: rect(x, y, w, h),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.,
                opacityBrush: std::mem::ManuallyDrop::new(Some(brush.into())),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            self.rt.PushLayer(&params, None);
            let mut params = params;
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
            std::mem::ManuallyDrop::drop(&mut params.opacityBrush);
            true
        }
    }
    pub fn pop_layer(&self) {
        unsafe { self.rt.PopLayer() }
    }
    pub fn fill_linear_gradient(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        p0: (f32, f32),
        p1: (f32, f32),
        stops: &[(f32, u32, f32)],
    ) {
        if w <= 0. || h <= 0. || stops.is_empty() {
            return;
        }
        let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|&(pos, col, alpha)| D2D1_GRADIENT_STOP {
                position: pos,
                color: color(col, alpha),
            })
            .collect();
        unsafe {
            let Ok(coll) = self.rt.CreateGradientStopCollection(
                &d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                return;
            };
            let Ok(brush) = self.rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { X: p0.0, Y: p0.1 },
                    endPoint: Vector2 { X: p1.0, Y: p1.1 },
                },
                None,
                &coll,
            ) else {
                return;
            };
            self.rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(x, y, w, h),
                    radiusX: r,
                    radiusY: r,
                },
                &brush,
            );
        }
    }
    pub fn fill_radial_gradient(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        center: (f32, f32),
        radius: (f32, f32),
        stops: &[(f32, u32, f32)],
    ) {
        if w <= 0. || h <= 0. || stops.is_empty() {
            return;
        }
        let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|&(pos, col, alpha)| D2D1_GRADIENT_STOP {
                position: pos,
                color: color(col, alpha),
            })
            .collect();
        unsafe {
            let Ok(coll) = self.rt.CreateGradientStopCollection(
                &d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                return;
            };
            let Ok(brush) = self.rt.CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: Vector2 {
                        X: center.0,
                        Y: center.1,
                    },
                    gradientOriginOffset: Vector2::default(),
                    radiusX: radius.0.max(1.),
                    radiusY: radius.1.max(1.),
                },
                None,
                &coll,
            ) else {
                return;
            };
            self.rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(x, y, w, h),
                    radiusX: r,
                    radiusY: r,
                },
                &brush,
            );
        }
    }
    /// 分层柔和阴影（近距接触影 + 远距漫射环境影），深浅主题自适应透明度。
    pub fn shadow(&self, x: f32, y: f32, w: f32, h: f32, r: f32, elevation: f32, dark: bool) {
        self.shadow_alpha(x, y, w, h, r, elevation, dark, 1.);
    }
    pub fn shadow_alpha(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        elevation: f32,
        dark: bool,
        alpha: f32,
    ) {
        if elevation <= 0. || w <= 0. || h <= 0. || alpha <= 0.01 {
            return;
        }
        let col = if dark { 0x050408 } else { 0x1a1210 };
        let base_a = (if dark { 0.14 } else { 0.065 }) * alpha;
        // 近距接触影
        self.tint(
            x - 0.5,
            y + (elevation * 0.25).min(2.),
            w + 1.,
            h + 1.,
            r + 0.5,
            col,
            base_a * 1.15,
        );
        // 多层柔和漫射环境影
        for (spread, dy, mul) in [(1.5, 0.55, 0.72), (3.0, 0.9, 0.42), (4.5, 1.25, 0.2)] {
            let s = spread * (elevation / 4.).clamp(0.4, 2.2);
            let oy = dy * elevation.min(8.);
            self.tint(
                x - s,
                y + oy - s * 0.35,
                w + s * 2.,
                h + s * 1.35,
                r + s * 0.85,
                col,
                base_a * mul,
            );
        }
    }
    /// 绘制平滑贝塞尔折线与自上而下的渐变面积填充（用于性能趋势图）。
    pub fn draw_area_curve(
        &self,
        pts: &[(f32, f32)],
        top_y: f32,
        base_y: f32,
        col: u32,
        fill_alpha: f32,
        stroke_width: f32,
    ) {
        if pts.len() < 2 {
            return;
        }
        unsafe {
            let Ok(stroke_geom) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = stroke_geom.Open() else {
                return;
            };
            sink.BeginFigure(Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_HOLLOW);
            for i in 0..pts.len() - 1 {
                let p0 = pts[i.saturating_sub(1)];
                let p1 = pts[i];
                let p2 = pts[i + 1];
                let p3 = pts[(i + 2).min(pts.len() - 1)];
                let c1x = p1.0 + (p2.0 - p0.0) / 6.;
                let c1y = (p1.1 + (p2.1 - p0.1) / 6.).clamp(top_y, base_y);
                let c2x = p2.0 - (p3.0 - p1.0) / 6.;
                let c2y = (p2.1 - (p3.1 - p1.1) / 6.).clamp(top_y, base_y);
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: Vector2 { X: c1x, Y: c1y },
                    point2: Vector2 { X: c2x, Y: c2y },
                    point3: Vector2 { X: p2.0, Y: p2.1 },
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_err() {
                return;
            }
            if fill_alpha > 0.
                && let Ok(area_geom) = self.factory.CreatePathGeometry()
                && let Ok(asink) = area_geom.Open()
            {
                asink.BeginFigure(
                    Vector2 {
                        X: pts[0].0,
                        Y: base_y,
                    },
                    D2D1_FIGURE_BEGIN_FILLED,
                );
                asink.AddLine(Vector2 { X: pts[0].0, Y: pts[0].1 });
                for i in 0..pts.len() - 1 {
                    let p0 = pts[i.saturating_sub(1)];
                    let p1 = pts[i];
                    let p2 = pts[i + 1];
                    let p3 = pts[(i + 2).min(pts.len() - 1)];
                    let c1x = p1.0 + (p2.0 - p0.0) / 6.;
                    let c1y = (p1.1 + (p2.1 - p0.1) / 6.).clamp(top_y, base_y);
                    let c2x = p2.0 - (p3.0 - p1.0) / 6.;
                    let c2y = (p2.1 - (p3.1 - p1.1) / 6.).clamp(top_y, base_y);
                    asink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 { X: c1x, Y: c1y },
                        point2: Vector2 { X: c2x, Y: c2y },
                        point3: Vector2 { X: p2.0, Y: p2.1 },
                    });
                }
                asink.AddLine(Vector2 {
                    X: pts.last().unwrap().0,
                    Y: base_y,
                });
                asink.EndFigure(D2D1_FIGURE_END_CLOSED);
                if asink.Close().is_ok() {
                    let stops = [
                        D2D1_GRADIENT_STOP {
                            position: 0.,
                            color: color(col, fill_alpha),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.,
                            color: color(col, 0.),
                        },
                    ];
                    if let Ok(coll) = self.rt.CreateGradientStopCollection(
                        &stops,
                        D2D1_GAMMA_2_2,
                        D2D1_EXTEND_MODE_CLAMP,
                    ) && let Ok(brush) = self.rt.CreateLinearGradientBrush(
                        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: Vector2 { X: 0., Y: top_y },
                            endPoint: Vector2 { X: 0., Y: base_y },
                        },
                        None,
                        &coll,
                    ) {
                        self.rt.FillGeometry(&area_geom, &brush, None);
                    }
                }
            }
            self.rt.DrawGeometry(
                &stroke_geom,
                self.ink(col, 1.),
                stroke_width,
                self.round_stroke.as_ref(),
            );
        }
    }
    /// 设计系统 2.0 统一浮窗容器原语：柔和外投影 + 主题底面 + 顶边 1px 折光高光条 + 精致轮廓边。
    pub fn draw_surface(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        elevation: f32,
        opacity: f32,
    ) {
        self.shadow(x, y, w, h, r, elevation, self.dark);
        self.tint(x, y, w, h, r, self.bg, opacity);
        // 顶边 1px 柔和折光高光条（模拟微光学上边缘倒角）
        let inset = r.min(w * 0.25);
        if w > inset * 2. + 8. {
            self.fill_linear_gradient(
                x + inset,
                y + 1.,
                w - inset * 2.,
                1.2,
                0.6,
                (x + inset, y + 1.),
                (x + w - inset, y + 1.),
                &[
                    (0., 0xffffff, 0.),
                    (0.35, 0xffffff, if self.dark { 0.22 } else { 0.58 }),
                    (0.65, 0xffffff, if self.dark { 0.22 } else { 0.58 }),
                    (1., 0xffffff, 0.),
                ],
            );
        }
        self.border(
            x + 0.5,
            y + 0.5,
            w - 1.,
            h - 1.,
            r,
            self.line,
            if self.dark { 0.92 } else { 0.85 },
            1.,
        );
    }
    pub fn draw_toast(&self, msg: &str, alpha: f32) {
        let a = alpha.clamp(0., 1.);
        if msg.is_empty() || a <= 0.01 {
            return;
        }
        let tw = (self.measure(msg, 13.).ceil() + 44.).clamp(140., (self.w - 40.).max(140.));
        let th = 36.;
        let x = (self.w - tw) * 0.5;
        let y = self.h - th - 20. + (1. - a) * 8.;
        self.shadow_alpha(x, y, tw, th, 18., 4., self.dark, a);
        self.tint(
            x,
            y,
            tw,
            th,
            18.,
            if self.dark { 0x2f2d34 } else { 0x302928 },
            0.94 * a,
        );
        self.border(
            x + 0.5,
            y + 0.5,
            tw - 1.,
            th - 1.,
            18.,
            self.accent,
            0.45 * a,
            1.,
        );
        self.center_alpha(msg, x + 12., y, tw - 24., th, 13., 0xfff9f4, false, a);
    }
    fn ink(&self, c: u32, a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(c, a)) };
        &self.brush
    }
    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        let opacity = if self.acrylic && c == self.card {
            0.46
        } else {
            1.
        };
        self.tint(x, y, w, h, r, c, opacity)
    }
    pub fn tint(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32, a: f32) {
        if w <= 0. || h <= 0. || a <= 0. {
            return;
        }
        unsafe {
            self.rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(x, y, w, h),
                    radiusX: r,
                    radiusY: r,
                },
                self.ink(c, a),
            )
        }
    }
    pub fn border(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32, a: f32, th: f32) {
        if w <= 0. || h <= 0. || a <= 0. || th <= 0. {
            return;
        }
        unsafe {
            self.rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: rect(x, y, w, h),
                    radiusX: r,
                    radiusY: r,
                },
                self.ink(c, a),
                th,
                None,
            )
        }
    }
    pub fn stroke(&self, x: f32, y: f32, x2: f32, y2: f32, width: f32, c: u32) {
        self.stroke_alpha(x, y, x2, y2, width, c, 1.)
    }
    pub fn stroke_alpha(&self, x: f32, y: f32, x2: f32, y2: f32, width: f32, c: u32, a: f32) {
        unsafe {
            self.rt.DrawLine(
                Vector2 { X: x, Y: y },
                Vector2 { X: x2, Y: y2 },
                self.ink(c, a),
                width,
                self.round_stroke.as_ref(),
            )
        }
    }
    pub fn text(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, b: bool) {
        self.label(s, x, y, w, h, size, c, if b { 700 } else { 400 }, false, false, false)
    }
    pub fn text_w(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, weight: u16) {
        self.label(s, x, y, w, h, size, c, weight, false, false, false)
    }
    pub fn text_num(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, b: bool) {
        self.label(s, x, y, w, h, size, c, if b { 600 } else { 400 }, false, false, true)
    }
    pub fn center(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, b: bool) {
        self.label_alpha(s, x, y, w, h, size, c, if b { 700 } else { 400 }, true, false, false, 1.)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn center_alpha(
        &self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        c: u32,
        b: bool,
        alpha: f32,
    ) {
        self.label_alpha(
            s,
            x,
            y,
            w,
            h,
            size,
            c,
            if b { 700 } else { 400 },
            true,
            false,
            false,
            alpha,
        )
    }
    pub fn center_num(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, b: bool) {
        self.label(s, x, y, w, h, size, c, if b { 600 } else { 400 }, true, false, true)
    }
    pub fn icon(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32) {
        if matches!(s, "\u{e7f4}" | "\u{e993}" | "\u{e994}" | "\u{e995}" | "\u{e74f}") {
            let x = x + (w - size) / 2.;
            let y = y + (h - size) / 2.;
            let d = size / 20.;
            if s == "\u{e7f4}" {
                self.border(x + d, y + 2. * d, 18. * d, 12. * d, 2.2 * d, c, 1., 1.55 * d);
                self.fill(x + 9.1 * d, y + 14. * d, 1.8 * d, 3.3 * d, 0.5 * d, c);
                self.fill(x + 5. * d, y + 16.8 * d, 10. * d, 1.55 * d, 0.78 * d, c);
            } else {
                let line = |a: f32, b: f32, u: f32, v: f32| {
                    self.stroke(x + a * d, y + b * d, x + u * d, y + v * d, 1.55 * d, c);
                };
                let body = [
                    (1.8, 7.2),
                    (5.2, 7.2),
                    (9.8, 3.2),
                    (9.8, 16.8),
                    (5.2, 12.8),
                    (1.8, 12.8),
                    (1.8, 7.2),
                ];
                for pair in body.windows(2) {
                    line(pair[0].0, pair[0].1, pair[1].0, pair[1].1)
                }
                if s == "\u{e74f}" {
                    line(13.5, 7.5, 18.5, 12.5);
                    line(13.5, 12.5, 18.5, 7.5);
                } else {
                    // 三档圆滑声波（低/中/高音量自适应波纹数）
                    let waves: &[f32] = match s {
                        "\u{e993}" => &[4.2],
                        "\u{e994}" => &[4.2, 7.2],
                        _ => &[4.0, 6.7, 9.3],
                    };
                    for &radius in waves {
                        let span = if radius < 5. { 0.75 } else { 0.92 };
                        let steps = 8usize;
                        let pt = |i: usize| {
                            let angle = -span + (2. * span * i as f32 / steps as f32);
                            let (sin, cos) = angle.sin_cos();
                            (9.8 + radius * cos, 10. + radius * sin)
                        };
                        for i in 0..steps {
                            let ((a, b), (u, v)) = (pt(i), pt(i + 1));
                            line(a, b, u, v);
                        }
                    }
                }
            }
            return;
        }
        if s == "\u{e838}" {
            // 统一文件夹轮廓（带圆头端点），避免系统图标字体在不同 Windows 版本中切换字形。
            let x = x + (w - size) * 0.5;
            let y = y + (h - size) * 0.5;
            let d = size / 20.;
            self.border(x + d, y + 5.2 * d, 18. * d, 11.8 * d, 2.2 * d, c, 1., 1.5 * d);
            self.stroke(x + d, y + 7. * d, x + d, y + 3.2 * d, 1.5 * d, c);
            self.stroke(x + d, y + 3.2 * d, x + 7.2 * d, y + 3.2 * d, 1.5 * d, c);
            self.stroke(x + 7.2 * d, y + 3.2 * d, x + 9.4 * d, y + 5.2 * d, 1.5 * d, c);
            return;
        }
        self.label(s, x, y, w, h, size, c, 400, true, true, false)
    }
    #[allow(clippy::too_many_arguments)]
    fn label(
        &self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        c: u32,
        weight: u16,
        center: bool,
        icon: bool,
        tabular: bool,
    ) {
        self.label_alpha(s, x, y, w, h, size, c, weight, center, icon, tabular, 1.)
    }
    #[allow(clippy::too_many_arguments)]
    fn label_alpha(
        &self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        c: u32,
        weight: u16,
        center: bool,
        icon: bool,
        tabular: bool,
        alpha: f32,
    ) {
        if s.is_empty() || w <= 0. || h <= 0. || alpha <= 0.01 {
            return;
        }
        if let Some(layout) =
            self.layout(s, (size.to_bits(), weight, center, icon, tabular), w, h, false)
        {
            unsafe {
                self.rt.DrawTextLayout(
                    Vector2 { X: x, Y: y },
                    &layout,
                    self.ink(c, alpha),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }
    }
    pub fn caption(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32) {
        if let Some(layout) = self.layout(s, (size.to_bits(), 400, true, false, false), w, h, true) {
            unsafe {
                self.rt.DrawTextLayout(
                    Vector2 { X: x, Y: y },
                    &layout,
                    self.ink(c, 1.),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }
    }
    pub fn measure(&self, text: &str, size: f32) -> f32 {
        self.measure_impl(text, size, false)
    }
    pub fn measure_num(&self, text: &str, size: f32) -> f32 {
        self.measure_impl(text, size, true)
    }
    fn measure_impl(&self, text: &str, size: f32, tabular: bool) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if let Some(layout) = self.layout(
            text,
            (size.to_bits(), 400, false, false, tabular),
            65536.,
            64.,
            false,
        ) && unsafe { layout.GetMetrics(&mut metrics) }.is_ok()
        {
            return metrics.widthIncludingTrailingWhitespace;
        }
        text.chars().count() as f32 * size * TEXT_SCALE
    }
    // 动画帧只改变位置和颜色，零分配复用排版及省略号，LRU 淘汰动态数字。
    fn layout(&self, s: &str, key: Font, w: f32, h: f32, wrap: bool) -> Option<IDWriteTextLayout> {
        let (wb, hb) = (w.to_bits(), h.to_bits());
        let hash = layout_hash(key, wb, hb, wrap, s);
        let mut cache = self.layouts.borrow_mut();
        if let Some(layout) = cache.get(hash, key, wb, hb, wrap, s) {
            return Some(layout);
        }
        let (size, weight, center, icon, tabular) = key;
        unsafe {
            let mut formats = self.formats.borrow_mut();
            if let std::collections::hash_map::Entry::Vacant(e) = formats.entry(key) {
                let size = f32::from_bits(size);
                let family = if icon {
                    windows_core::HSTRING::from(icon_font_name(&self.write))
                } else {
                    windows_core::HSTRING::from(self.ui_font.as_str())
                };
                let dwrite_weight = match weight {
                    650.. => DWRITE_FONT_WEIGHT_BOLD,
                    550..=649 => DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    450..=549 => DWRITE_FONT_WEIGHT_MEDIUM,
                    _ => DWRITE_FONT_WEIGHT_NORMAL,
                };
                let Ok(f) = self.write.CreateTextFormat(
                    &family,
                    None,
                    dwrite_weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    if icon { size } else { size * TEXT_SCALE },
                    w!("zh-CN"),
                ) else {
                    return None;
                };
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                if center {
                    let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                }
                if !icon && let Ok(sign) = self.write.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            ..Default::default()
                        },
                        &sign,
                    );
                }
                e.insert(f);
            }
            let text: Vec<_> = s.encode_utf16().collect();
            perf::LAYOUT_CREATES.fetch_add(1, Ordering::Relaxed);
            let layout = self
                .write
                .CreateTextLayout(&text, &formats[&key], w, h)
                .ok()?;
            if tabular
                && let Some(typo) = &self.tabular_typo
            {
                let _ = layout.SetTypography(
                    typo,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: text.len() as u32,
                    },
                );
            }
            if wrap {
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_CHARACTER);
                let _ = layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 15., 12.);
            }
            if s.len() <= 1024 {
                cache.insert(hash, key, wb, hb, wrap, s, layout.clone());
            }
            Some(layout)
        }
    }
    pub fn image(&self, bytes: &[u8], width: u32, height: u32, x: f32, y: f32, w: f32, h: f32) {
        self.composite(bytes, width, height, x, y, w, h, 1.)
    }
    pub fn image_cached(
        &self,
        id: u64,
        bytes: &[u8],
        width: u32,
        height: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        self.composite_cached(id, 0, bytes, width, height, x, y, w, h, 1.)
    }
    pub fn composite_cached(
        &self,
        id: u64,
        ver: u64,
        bytes: &[u8],
        width: u32,
        height: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
    ) {
        if id == 0
            || width == 0
            || height == 0
            || width > 32768
            || height > 32768
            || bytes.len() < width as usize * height as usize * 4
        {
            return;
        }
        let img = self
            .bitmaps
            .borrow_mut()
            .fetch(&self.rt, id, ver, bytes, width, height);
        if let Some(img) = img {
            unsafe {
                self.rt.DrawBitmap(
                    &img,
                    Some(&rect(x, y, w, h)),
                    opacity,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }
    pub fn snapshot(&self) -> Option<ID2D1Bitmap> {
        let width = self.dib.size.cx as u32;
        let height = self.dib.size.cy as u32;
        unsafe {
            self.rt
                .CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(self.dib.bytes().as_ptr().cast()),
                    width * 4,
                    &D2D1_BITMAP_PROPERTIES {
                        pixelFormat: FORMAT,
                        dpiX: 96.,
                        dpiY: 96.,
                    },
                )
                .ok()
        }
    }
    pub fn blit(&self, bitmap: &ID2D1Bitmap, x: f32) {
        unsafe {
            self.rt.DrawBitmap(
                bitmap,
                Some(&rect(x, 0., self.w, self.h)),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
        }
    }
    pub fn composite(
        &self,
        bytes: &[u8],
        width: u32,
        height: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
    ) {
        if width == 0
            || height == 0
            || width > 32768
            || height > 32768
            || bytes.len() < width as usize * height as usize * 4
        {
            return;
        }
        unsafe {
            perf::BITMAP_CREATES.fetch_add(1, Ordering::Relaxed);
            if let Ok(img) = self.rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bytes.as_ptr().cast()),
                width * 4,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: FORMAT,
                    dpiX: 96.,
                    dpiY: 96.,
                },
            ) {
                self.rt.DrawBitmap(
                    &img,
                    Some(&rect(x, y, w, h)),
                    opacity,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }
    pub fn snow(&self, x: f32, y: f32, r: f32, c: u32) {
        for i in 0..6 {
            let (s, t) = (std::f32::consts::PI * i as f32 / 3.).sin_cos();
            self.stroke(x, y, x + r * s, y + r * t, r / 7., c);
            for k in [-1., 1.] {
                self.stroke(
                    x + 0.56 * r * s,
                    y + 0.56 * r * t,
                    x + r * (0.82 * s + k * 0.25 * t),
                    y + r * (0.82 * t - k * 0.25 * s),
                    r / 7.,
                    c,
                );
            }
        }
    }
}
