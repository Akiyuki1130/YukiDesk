//! 玻璃只在窗口可见且需要新采样时唤醒工作线程。绘制线程只取已完成的帧，
//! 不等待显卡、壁纸解码或窗口采集。取色和折射使用同一帧，避免文字与背景错位。
mod capture;
mod wallpaper;

use crate::draw::Canvas;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        LazyLock,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

/// 64×64 无缝高频蓝噪声抖动表（[-2, +2]），用于消除液态玻璃渐变色带。
static BLUE_NOISE: LazyLock<[i8; 4096]> = LazyLock::new(|| {
    let mut lut = [0i8; 4096];
    for y in 0..64 {
        for x in 0..64 {
            // Interleaved Gradient Noise 具备优秀高频蓝噪声频谱分布。
            let n = (52.982_918 * ((0.067_110_56 * x as f32 + 0.005_837_15 * y as f32).fract()))
                .fract();
            lut[(y << 6) | x] = ((n * 4. - 2.).round() as i8).clamp(-2, 2);
        }
    }
    lut
});

pub fn set_wallpaper_wake(hwnd: HWND) {
    wallpaper::set_wake(hwnd);
}

pub fn wallpaper_epoch() -> u64 {
    wallpaper::current_epoch()
}

pub fn notify_wallpaper_changed() {
    wallpaper::notify_changed();
}

/// 从已缓存的主显示器半分辨率壁纸中提取和谐主色（供 Material You 壁纸取色使用）。
pub fn wallpaper_dominant_color() -> Option<u32> {
    wallpaper::dominant_color()
}

/// 获取主显示器缓存壁纸的预览切片（BGRA, w, h），供设置页“真·光学预览舞台”使用。
pub fn wallpaper_preview_slice(w: u32, h: u32) -> Option<Vec<u8>> {
    wallpaper::preview_slice(w, h)
}
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE},
};

type Pixel = [u8; 4];
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Screen,
    Panel,
    Windows,
    Wallpaper,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Spec {
    hwnd: isize,
    area: RECT,
    mode: Mode,
    blur: usize,
    fade: u32,
    skip_cpu_blur: bool,
}

impl Spec {
    fn width(self) -> usize {
        ((self.area.right - self.area.left) as usize).div_ceil(2)
    }
    fn height(self) -> usize {
        ((self.area.bottom - self.area.top) as usize).div_ceil(2)
    }
}

fn num(s: &Value, key: &str, default: f32) -> f32 {
    s[key].as_f64().map_or(default, |v| v as f32)
}
fn fraction(s: &Value, key: &str, default: f32) -> f32 {
    num(s, key, default).clamp(0., 1.)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Style {
    blur: f32,
    tint: u32,
    amount: f32,
    opacity: f32,
    lens: f32,
    rim: f32,
    chroma: f32,
    lift: f32,
}

impl Style {
    fn new(s: &Value) -> Self {
        let liquid = s["PillMaterial"] == 4;
        let style = s["GlassStyle"].as_i64().unwrap_or(0);
        let frost = fraction(
            s,
            "GlassFrost",
            match style {
                1 => 0.75,
                2 => 0.5,
                _ => 0.25,
            },
        );
        let opacity = fraction(s, "GlassOpacity", 1.);
        if liquid && style != 2 {
            let blur = if frost <= 0.25 {
                2. + 36. * frost
            } else {
                11. + 22. * (frost - 0.25)
            };
            let amount = if frost <= 0.25 {
                0.22 * frost
            } else {
                0.055 + 0.19 * (frost - 0.25)
            };
            let (tint, lens, rim, lift) = if style == 1 {
                (0xfcf6ed, 0.39, 0.46, 0.21)
            } else {
                (0xfaf4ec, 0.63, 0.6, 0.24)
            };
            return Self {
                blur,
                tint,
                amount,
                opacity,
                lens,
                rim,
                chroma: 0.,
                lift,
            };
        }
        let color = s["GlassTint"]
            .as_str()
            .unwrap_or("")
            .trim_start_matches('#');
        let tint = u32::from_str_radix(color, 16).unwrap_or(0x14141c);
        let mut blur = num(s, "GlassBlurRadius", 24.).clamp(0., 60.);
        let mut amount = fraction(s, "GlassTintOpacity", 0.18);
        if liquid {
            blur = if frost <= 0.5 {
                2. + (blur - 2.) * frost * 2.
            } else {
                blur + ((2. * blur).min(60.) - blur) * (frost * 2. - 1.)
            };
            amount = (amount * 2. * frost).min(1.);
        }
        let lens = if liquid {
            fraction(s, "GlassRefraction", 0.45)
        } else {
            0.
        };
        let rim = if liquid {
            fraction(s, "GlassRim", 0.5)
        } else {
            0.
        };
        let chroma = if liquid {
            fraction(s, "GlassChroma", 0.35)
        } else {
            0.
        };
        Self {
            blur,
            tint,
            amount,
            opacity,
            lens,
            rim,
            chroma,
            lift: 0.,
        }
    }
}

#[derive(Default)]
pub struct Frame {
    sharp: Vec<Pixel>,
    body: Vec<Pixel>,
    width: usize,
    height: usize,
}

impl Frame {
    /// 从给定 BGRA 预览底图构建离屏玻璃帧，供设置页真·所见即所得光学预览舞台直接渲染。
    pub fn from_bgra_preview(bgra: &[u8], w: u32, h: u32, blur: usize) -> Self {
        let mut pixels = Vec::with_capacity((w as usize).saturating_mul(h as usize));
        for ch in bgra.chunks_exact(4) {
            pixels.push([ch[0], ch[1], ch[2], 255]);
        }
        let mut frame = Self::default();
        let spec = Spec {
            hwnd: 0,
            area: RECT {
                left: 0,
                top: 0,
                right: (w * 2) as i32,
                bottom: (h * 2) as i32,
            },
            mode: Mode::Wallpaper,
            blur,
            fade: 0,
            skip_cpu_blur: false,
        };
        let mut scratch = Vec::new();
        frame.prepare(spec, &pixels, &mut scratch);
        frame
    }

    /// 将当前预览帧按真实光学参数渲染到指定胶囊区域，返回 `(bgra, w, h, dark)`。
    pub fn render_preview_pill(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        s: &Value,
        scale: f32,
    ) -> (Vec<u8>, u32, u32, bool) {
        let style = Style::new(s);
        let pw = (w * scale).ceil().max(1.) as u32;
        let ph = (h * scale).ceil().max(1.) as u32;
        let shape = Shape {
            x,
            y,
            w,
            h,
            r,
            style,
            scale,
            width: pw,
            height: ph,
        };
        let mut bytes = Vec::new();
        let (dark, _) = self.render_ex(shape, None, &mut bytes);
        (bytes, pw, ph, dark)
    }

    fn prepare(&mut self, spec: Spec, pixels: &[Pixel], scratch: &mut Vec<Pixel>) {
        self.width = spec.width();
        self.height = spec.height();
        self.sharp.clear();
        self.sharp.extend_from_slice(pixels);
        self.body.clear();
        self.body.extend_from_slice(pixels);
        if spec.blur != 0 && !spec.skip_cpu_blur {
            scratch.resize(pixels.len(), [0; 4]);
            for _ in 0..3 {
                blur_rows(&self.body, scratch, self.width, self.height, spec.blur);
                blur_rows(scratch, &mut self.body, self.height, self.width, spec.blur);
            }
            // Vibrancy 柔和饱和度增艳（1.14x 围绕 BT.709 亮度轴拉升），通透自然不发荧光。
            for p in &mut self.body {
                let b = p[0] as f32;
                let g = p[1] as f32;
                let r = p[2] as f32;
                let luma = b * 0.0722 + g * 0.7152 + r * 0.2126;
                p[0] = (luma + (b - luma) * 1.14).clamp(0., 255.) as u8;
                p[1] = (luma + (g - luma) * 1.14).clamp(0., 255.) as u8;
                p[2] = (luma + (r - luma) * 1.14).clamp(0., 255.) as u8;
            }
        }
    }

    fn sample_bilinear(&self, buf: &[Pixel], x: f32, y: f32) -> Pixel {
        let max_x = (self.width - 1) as f32;
        let max_y = (self.height - 1) as f32;
        let cx = x.clamp(0., max_x);
        let cy = y.clamp(0., max_y);
        let x0 = cx as usize;
        let y0 = cy as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;
        let p00 = buf[y0 * self.width + x0];
        let p10 = buf[y0 * self.width + x1];
        let p01 = buf[y1 * self.width + x0];
        let p11 = buf[y1 * self.width + x1];
        let w00 = (1. - fx) * (1. - fy);
        let w10 = fx * (1. - fy);
        let w01 = (1. - fx) * fy;
        let w11 = fx * fy;
        [
            (p00[0] as f32 * w00 + p10[0] as f32 * w10 + p01[0] as f32 * w01 + p11[0] as f32 * w11
                + 0.5) as u8,
            (p00[1] as f32 * w00 + p10[1] as f32 * w10 + p01[1] as f32 * w01 + p11[1] as f32 * w11
                + 0.5) as u8,
            (p00[2] as f32 * w00 + p10[2] as f32 * w10 + p01[2] as f32 * w01 + p11[2] as f32 * w11
                + 0.5) as u8,
            255,
        ]
    }

    #[cfg(test)]
    fn render(&self, shape: Shape, prev_dark: Option<bool>, bytes: &mut Vec<u8>) -> bool {
        self.render_ex(shape, prev_dark, bytes).0
    }

    fn render_ex(&self, shape: Shape, prev_dark: Option<bool>, bytes: &mut Vec<u8>) -> (bool, bool) {
        let Shape {
            x,
            y,
            w,
            h,
            r,
            style,
            scale,
            width,
            height,
        } = shape;
        let (dx, dy) = (w / width as f32, h / height as f32);
        let (cx, cy) = (w * 0.5, h * 0.5);
        let r = r.min(cx).min(cy).max(0.);
        let edge = (r * 0.53).clamp(3., 13.);
        let tint = style.tint.to_le_bytes();
        let base_light = style.lift * 0.29;
        let interior_alpha = (255. * style.opacity + 0.5) as u8;
        let noise = &*BLUE_NOISE;
        let apply_noise = style.blur > 0. && style.opacity > 0.05;
        // 预计算内框查找表：胶囊/面板内部非边缘像素无需 SDF、sqrt 与折射，直接查表降耗 ~75%。
        let mut lut = [[0u8; 256]; 3];
        for ch in 0..3 {
            let t = tint[ch] as f32 * style.amount;
            let k = 1. - style.amount;
            for v in 0..256 {
                let c = v as f32 * k + t;
                let c = c + (255. - c) * base_light;
                lut[ch][v] = ((c * style.opacity + 0.5) as u8).min(interior_alpha);
            }
        }
        let inner_y_min = edge;
        let inner_y_max = h - edge;
        let inner_x_min = edge;
        let inner_x_max = w - edge;
        let mut sum_luma = 0u64;
        let mut sum_luma_sq = 0u64;
        let mut pixels_n = 0u64;
        bytes.clear();
        bytes.resize(width as usize * height as usize * 4, 0);
        for (j, row) in bytes.chunks_exact_mut(width as usize * 4).enumerate() {
            let py = (j as f32 + 0.5) * dy;
            let sy = (y + py) * scale;
            let y_in_edge = py >= inner_y_min && py <= inner_y_max;
            let y_in_r = py >= r && py <= h - r;
            let vy = py - cy;
            let qy = vy.abs() - cy + r;
            let row_idx = ((sy as usize).min(self.height - 1)) * self.width;
            let noise_row = (j & 63) << 6;
            for (i, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let px = (i as f32 + 0.5) * dx;
                let sx = (x + px) * scale;
                let dither = if apply_noise {
                    noise[noise_row | (i & 63)] as i16
                } else {
                    0
                };
                // 仅对严格位于圆角十字安全内区的像素走查表快路径，避免在 45° 圆角高光区切出直角阶梯。
                let safe_interior = r == 0.
                    || (y_in_r && px >= inner_x_min && px <= inner_x_max)
                    || (y_in_edge && px >= r && px <= w - r);
                if safe_interior {
                    if style.opacity <= 0. {
                        continue;
                    }
                    let body = self.body[row_idx + (sx as usize).min(self.width - 1)];
                    pixel[0] = (lut[0][body[0] as usize] as i16 + dither)
                        .clamp(0, interior_alpha as i16) as u8;
                    pixel[1] = (lut[1][body[1] as usize] as i16 + dither)
                        .clamp(0, interior_alpha as i16) as u8;
                    pixel[2] = (lut[2][body[2] as usize] as i16 + dither)
                        .clamp(0, interior_alpha as i16) as u8;
                    pixel[3] = interior_alpha;
                    let l = (body[0] as u64 * 7 + body[1] as u64 * 72 + body[2] as u64 * 21) / 100;
                    sum_luma += l;
                    sum_luma_sq += l * l;
                    pixels_n += 1;
                    continue;
                }
                let vx = px - cx;
                let qx = vx.abs() - cx + r;
                // 圆角矩形到边界的有符号距离和法线。仅轮廓附近进行双线性折射与三层光学轮廓。
                let (distance, nx, ny) = if qx > 0. && qy > 0. {
                    let norm = (qx * qx + qy * qy).sqrt();
                    (r - norm, vx.signum() * qx / norm, vy.signum() * qy / norm)
                } else if qx > qy {
                    (r - qx, vx.signum(), 0.)
                } else {
                    (r - qy, 0., vy.signum())
                };
                if distance < -0.5 {
                    continue;
                }
                let alpha = (distance + 0.5).min(1.) * style.opacity;
                if alpha <= 0. {
                    continue;
                }
                let (mut u, mut v) = (sx, sy);
                let mut edge_clarity = 0.;
                let mut chroma_d = 0.;
                let mut rim = 0.;
                let mut dark_edge = 0.;
                if distance < edge && r > 0. {
                    let t = (1. - distance.max(0.) / edge).powi(2);
                    if style.lens > 0. {
                        // 单光线连续折射：唯一折射坐标采样模糊底图，杜绝原位置与偏移锐图双重曝光重影。
                        let offset = t * style.lens * scale * edge.min(10.) * 0.65;
                        u = sx - nx * offset;
                        v = sy - ny * offset;
                        edge_clarity = t * t * style.lens * 0.16;
                        if style.chroma > 0. {
                            chroma_d = style.chroma * t * scale * 0.9;
                        }
                    }
                    // 三层微光学轮廓：顶左主镜面高光 + 底右环境反光 + 内侧吸光厚度暗边。
                    let top_left = (-0.60 * nx - 0.80 * ny).max(0.).powf(2.4);
                    let bottom_right = (0.55 * nx + 0.83 * ny).max(0.).powf(2.0);
                    let base_rim = 0.14 + 0.52 * top_left + 0.20 * bottom_right;
                    rim = t * t * style.rim * base_rim;
                    if distance > 1.0 && distance < 3.8 {
                        let band = 1. - ((distance - 2.3).abs() / 1.5).min(1.);
                        dark_edge = band * style.rim * 0.085;
                    }
                }
                let mut base_col = self.sample_bilinear(&self.body, u, v);
                if edge_clarity > 0.001 {
                    let sharp = self.sample_bilinear(&self.sharp, u, v);
                    for ch in 0..3 {
                        base_col[ch] = (base_col[ch] as f32 * (1. - edge_clarity)
                            + sharp[ch] as f32 * edge_clarity
                            + 0.5) as u8;
                    }
                }
                if chroma_d > 0.05 {
                    base_col[0] = self.sample_bilinear(&self.body, u + nx * chroma_d, v + ny * chroma_d)[0];
                    base_col[2] = self.sample_bilinear(&self.body, u - nx * chroma_d, v - ny * chroma_d)[2];
                }
                let light = base_light + rim;
                let a8 = (255. * alpha + 0.5) as u8;
                for channel in 0..3 {
                    let c = base_col[channel] as f32 * (1. - style.amount)
                        + tint[channel] as f32 * style.amount;
                    let c = (c * (1. - dark_edge)).max(0.);
                    let c = c + (255. - c) * light;
                    let v = (c * alpha + 0.5) as i16 + dither;
                    pixel[channel] = v.clamp(0, a8 as i16) as u8;
                }
                pixel[3] = a8;
                let l =
                    (base_col[0] as u64 * 7 + base_col[1] as u64 * 72 + base_col[2] as u64 * 21)
                        / 100;
                sum_luma += l;
                sum_luma_sq += l * l;
                pixels_n += 1;
            }
        }
        let n = pixels_n.max(1) as f32;
        let base = sum_luma as f32 / n;
        let variance = (sum_luma_sq as f32 / n - base * base).max(0.);
        let high_variance = variance.sqrt() > 48.;
        let tint_luma = tint[0] as f32 * 0.07 + tint[1] as f32 * 0.72 + tint[2] as f32 * 0.21;
        let luma = base * (1. - style.amount) + tint_luma * style.amount;
        let perceived = luma + (255. - luma) * base_light;
        // 亮度滞回（138 / 160），防止临界亮度壁纸导致前景文字黑白剧烈闪烁。
        let dark = match prev_dark {
            Some(true) => perceived < 160.,
            Some(false) => perceived < 138.,
            None => perceived < 149.,
        };
        (dark, high_variance)
    }
}

// 行方向滑动求和，同时转置，下一趟直接复用。半分辨率上三轮盒式模糊逼近高斯。
fn blur_rows(src: &[Pixel], dst: &mut [Pixel], w: usize, h: usize, radius: usize) {
    for (y, row) in src.chunks_exact(w).enumerate() {
        let r = radius.min(w - 1);
        let div = r * 2 + 1;
        let mut sum = [0usize; 3];
        for k in 0..3 {
            sum[k] = (r + 1) * row[0][k] as usize;
        }
        for p in row.iter().take(r + 1).skip(1) {
            for k in 0..3 {
                sum[k] += p[k] as usize;
            }
        }
        for x in 0..w {
            let a = row[x.saturating_sub(r)];
            let b = row[(x + r + 1).min(w - 1)];
            let p = &mut dst[x * h + y];
            for k in 0..3 {
                p[k] = ((sum[k] + r) / div) as u8;
                sum[k] = sum[k] + b[k] as usize - a[k] as usize;
            }
            p[3] = 255;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Shape {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    style: Style,
    scale: f32,
    width: u32,
    height: u32,
}
struct Tile {
    id: u64,
    ver: u64,
    shape: Shape,
    bytes: Vec<u8>,
    dark: bool,
    high_variance: bool,
}

struct Request {
    spec: Spec,
    recycle: Frame,
    refresh: bool,
}
struct Response {
    spec: Spec,
    frame: Frame,
    changed: bool,
    waiting: bool,
}
struct Worker {
    send: Sender<Request>,
    recv: Receiver<Response>,
}

impl Worker {
    fn start() -> Option<Self> {
        let (send, input) = mpsc::channel::<Request>();
        let (output, recv) = mpsc::channel();
        std::thread::Builder::new()
            .name("YukiDesk Glass".into())
            .spawn(move || {
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                    return;
                }
                let mut source = capture::Source::default();
                let mut previous = Vec::new();
                let mut scratch = Vec::new();
                let mut last = None;
                loop {
                    // 隐藏或面板定格后释放图形会话与暂存纹理。
                    let request = match input.recv_timeout(Duration::from_secs(3)) {
                        Ok(req) => req,
                        Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            source = capture::Source::default();
                            match input.recv() {
                                Ok(req) => req,
                                Err(_) => break,
                            }
                        }
                    };
                    let Request {
                        spec,
                        mut recycle,
                        refresh,
                    } = request;
                    let mut changed = false;
                    let waiting = source.read(spec);
                    if source.pixels.len() == spec.width() * spec.height()
                        && (refresh || last != Some(spec) || previous != source.pixels)
                    {
                        recycle.prepare(spec, &source.pixels, &mut scratch);
                        previous.clone_from(&source.pixels);
                        last = Some(spec);
                        changed = true;
                    }
                    if output
                        .send(Response {
                            spec,
                            frame: recycle,
                            changed,
                            waiting,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                drop(source);
                unsafe { RoUninitialize() }
            })
            .ok()?;
        Some(Self { send, recv })
    }
}

#[derive(Default)]
pub struct Glass {
    pub fade_in: f32,
    worker: Option<Worker>,
    pending: bool,
    frame: Frame,
    recycle: Frame,
    spec: Option<Spec>,
    affinity: Option<(isize, bool)>,
    next: Option<Instant>,
    idle: u16,
    waiting: bool,
    revision: u64,
    tile_ver: std::cell::Cell<u64>,
    wp_epoch: u64,
    cache: RefCell<Vec<Tile>>,
    slot_ids: RefCell<HashMap<u64, u64>>,
    last_dark: RefCell<HashMap<i32, bool>>,
}

impl Drop for Glass {
    fn drop(&mut self) {
        if let Some((raw, true)) = self.affinity
            && raw != 0
        {
            let hwnd = HWND(raw as _);
            unsafe {
                if windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() {
                    let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
                }
            }
        }
    }
}

impl Glass {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn next_delay(&self, now: Instant) -> Option<u32> {
        if self.pending {
            return Some(16);
        }
        // 静态壁纸模式由 WALLPAPER_EPOCH 事件驱动，空闲无需定时器唤醒。
        if self.spec.is_some_and(|s| s.mode == Mode::Wallpaper) && !self.waiting {
            return None;
        }
        self.next
            .map(|t| t.saturating_duration_since(now).as_millis().clamp(10, 1000) as u32)
    }
    // 切换面板保留采集线程和窗口属性，不跨位置复用旧画面。
    pub fn reopen(&mut self) {
        self.spec = None;
        self.next = None;
        self.idle = 0;
        self.cache.get_mut().clear();
    }
    /// 遮挡/锁屏休眠时释放后台采集线程与临时缓冲，但保留 `WDA_EXCLUDEFROMCAPTURE` 与末帧底图，
    /// 避免解除遮挡瞬间闪黑及反复切换亲和力触发 DWM 异常重绘。
    pub fn sleep(&mut self) {
        self.worker = None;
        self.pending = false;
        self.next = None;
        self.idle = 0;
        self.waiting = false;
        self.recycle = Frame::default();
        self.cache.get_mut().clear();
    }
    /// 顶栏或面板玻璃采样；`use_dcomp_batch` 仅在确实走 DComp GPU 批量路径时跳过后台 CPU 模糊。
    pub fn sample(&mut self, hwnd: HWND, p: POINT, c: &Canvas, s: &Value, panel: bool) -> bool {
        self.sample_with_batch(hwnd, p, c, s, panel, false)
    }

    pub fn sample_with_batch(
        &mut self,
        hwnd: HWND,
        p: POINT,
        c: &Canvas,
        s: &Value,
        panel: bool,
        use_dcomp_batch: bool,
    ) -> bool {
        let mut mode =
            if s["WallpaperOnlyCapture"] == true || panel && num(s, "PillMaterial", 0.) < 3. {
                Mode::Wallpaper
            } else if s["ShowInScreenCapture"] == true {
                Mode::Windows
            } else if panel {
                Mode::Panel
            } else {
                Mode::Screen
            };
        let key = (hwnd.0 as isize, matches!(mode, Mode::Screen | Mode::Panel));
        if self.affinity != Some(key) {
            let affinity = if key.1 {
                WDA_EXCLUDEFROMCAPTURE
            } else {
                WDA_NONE
            };
            if unsafe { SetWindowDisplayAffinity(hwnd, affinity) }.is_ok() {
                self.affinity = Some(key)
            } else {
                mode = Mode::Wallpaper
            }
        }
        let size = c.dib.size;
        if size.cx <= 0 || size.cy <= 0 || i64::from(size.cx) * i64::from(size.cy) > 16_000_000 {
            return false;
        }
        let area = RECT {
            left: p.x,
            top: p.y,
            right: p.x + size.cx,
            bottom: p.y + size.cy,
        };
        let style_cfg = Style::new(s);
        let blur_radius = if panel { 34. } else { style_cfg.blur };
        let blur = (blur_radius * c.dpi * 0.21).round().clamp(0., 80.) as usize;
        // 仅依据实际运行的 DComp 管线决定是否跳过后台 CPU 模糊；
        // 运行时切换 GpuAccel 不会销毁重建窗口，防止关开关后双算。
        let skip_cpu_blur = !panel && use_dcomp_batch;
        let spec = Spec {
            hwnd: key.0,
            area,
            mode,
            blur,
            fade: num(s, "WallpaperFadeDurationMs", 360.).clamp(0., 1200.) as u32,
            skip_cpu_blur,
        };
        if self.worker.is_none() {
            self.worker = Worker::start()
        }
        let Some(worker) = &self.worker else {
            return false;
        };
        let mut changed = false;
        if self.pending {
            match worker.recv.try_recv() {
                Ok(reply) => {
                    self.pending = false;
                    if reply.spec == spec && reply.changed {
                        self.recycle = std::mem::replace(&mut self.frame, reply.frame);
                        self.spec = Some(spec);
                        self.cache.get_mut().clear();
                        self.idle = 0;
                        self.revision = self.revision.wrapping_add(1);
                        changed = true;
                    } else {
                        self.recycle = reply.frame;
                        self.idle = self.idle.saturating_add(1);
                    }
                    self.waiting = reply.waiting;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.pending = false;
                    return false;
                }
            }
        }
        let now = Instant::now();
        let cur_wp_epoch = wallpaper::current_epoch();
        let wp_dirty = mode == Mode::Wallpaper && self.wp_epoch != cur_wp_epoch;
        if self.spec == Some(spec) {
            if panel && s["FreezePanelGlass"] == true && !self.waiting {
                return changed;
            }
            // 壁纸模式在未换壁纸且过渡完成时彻底 0Hz 休眠；换壁纸时绕过 1s 节流立刻刷新。
            if mode == Mode::Wallpaper && !self.waiting && !wp_dirty {
                return changed;
            }
            if !wp_dirty && self.next.is_some_and(|t| now < t) {
                return changed;
            }
        }
        self.wp_epoch = cur_wp_epoch;
        let configured = num(s, "GlassMaxFps", 0.).clamp(0., 300.);
        let mut hz = if configured > 0. {
            configured
        } else if panel {
            36.
        } else {
            48.
        };
        if mode == Mode::Panel {
            hz = hz.min(20.);
        }
        if !self.waiting {
            if mode == Mode::Wallpaper {
                hz = hz.min(1.)
            } else if self.idle >= 24 {
                hz = hz.min(4.)
            } else if self.idle >= 6 {
                hz = hz.min(12.)
            }
        }
        self.next = Some(now + Duration::from_secs_f32(1. / hz.max(1.)));
        let req = Request {
            spec,
            recycle: std::mem::take(&mut self.recycle),
            refresh: self.spec != Some(spec),
        };
        self.pending = worker.send.send(req).is_ok();
        changed
    }

    /// 为零 CPU 回读 GPU 批量液态玻璃管线提供当前整帧源纹理信息 `(frame_key, sharp_bgra, w, h, blur_radius_px)`。
    pub fn gpu_frame_source(&self, s: &Value, dpi: f32) -> Option<(u64, &[u8], u32, u32, f32)> {
        let spec = self.spec?;
        if self.frame.sharp.is_empty() || self.frame.width == 0 || self.frame.height == 0 {
            return None;
        }
        let frame_key = (spec.hwnd as u64).rotate_left(17) ^ self.revision.max(1);
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(
                self.frame.sharp.as_ptr().cast::<u8>(),
                self.frame.sharp.len() * 4,
            )
        };
        let style = Style::new(s);
        Some((
            frame_key,
            bytes,
            self.frame.width as u32,
            self.frame.height as u32,
            style.blur * dpi.max(0.5),
        ))
    }

    /// 零 CPU 回读路径：将玻璃实例收集到 GPU 批量缓冲（不回读一字节显存），并以极速 9 点采样返回 `(dark, high_variance)`。
    #[allow(clippy::too_many_arguments)]
    pub fn collect_batch_item(
        &self,
        c: &Canvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        s: &Value,
        apply_gap_fill: bool,
        out: &mut Vec<crate::render_gpu::GlassBatchItem>,
    ) -> Option<(bool, bool)> {
        let spec = self.spec?;
        if w <= 0. || h <= 0. || self.frame.sharp.is_empty() || self.frame.width == 0 || self.frame.height == 0 {
            return None;
        }
        if spec.width() != (c.dib.size.cx as usize).div_ceil(2)
            || spec.height() != (c.dib.size.cy as usize).div_ceil(2)
        {
            return None;
        }
        let mut style = Style::new(s);
        if apply_gap_fill {
            style.opacity *= fraction(s, "GlassGapFill", 0.);
        }
        if style.opacity <= 0. {
            return None;
        }
        let src_w = self.frame.width as f32;
        let src_h = self.frame.height as f32;
        let scale = c.dpi * 0.5;
        let clamped_r = r.min(w * 0.5).min(h * 0.5).max(0.);
        let edge = (clamped_r * 0.53).clamp(3., 13.);
        let [tb, tg, tr, _] = style.tint.to_le_bytes();
        out.push(crate::render_gpu::GlassBatchItem {
            target_rect_px: [x * c.dpi, y * c.dpi, w * c.dpi, h * c.dpi],
            target_size_pad: [c.dib.size.cx as f32, c.dib.size.cy as f32, 0., 0.],
            rect_size_radius_edge: [w, h, clamped_r, edge],
            uv_origin_extent: [
                (x * scale) / src_w,
                (y * scale) / src_h,
                (w * scale) / src_w,
                (h * scale) / src_h,
            ],
            tint_rgb_amount: [tr as f32 / 255., tg as f32 / 255., tb as f32 / 255., style.amount],
            optics: [style.opacity, style.lens, style.rim, style.chroma],
            extra: [style.lift, scale, src_w, src_h],
        });
        // 极速 4×3=12 点稀疏采样（<1μs）计算背景亮度迟滞与花壁纸方差护底。
        let bucket = (x / 16.).round() as i32;
        let prev = self.last_dark.borrow().get(&bucket).copied();
        let (mut sum, mut sum_sq, mut cnt) = (0f32, 0f32, 0f32);
        for gy in 0..3 {
            let py = (((y + h * (gy as f32 + 0.5) / 3.) * scale) as usize)
                .min(self.frame.height - 1);
            for gx in 0..4 {
                let px = (((x + w * (gx as f32 + 0.5) / 4.) * scale) as usize)
                    .min(self.frame.width - 1);
                let p = self.frame.sharp[py * self.frame.width + px];
                let mut l = p[0] as f32 * 0.07 + p[1] as f32 * 0.72 + p[2] as f32 * 0.21;
                let tl = tb as f32 * 0.07 + tg as f32 * 0.72 + tr as f32 * 0.21;
                l = l * (1. - style.amount) + tl * style.amount;
                l = (l + (255. - l) * style.lift * 0.29).clamp(0., 255.);
                sum += l;
                sum_sq += l * l;
                cnt += 1.;
            }
        }
        let mean = sum / cnt.max(1.);
        let var = (sum_sq / cnt.max(1.) - mean * mean).max(0.);
        let dark = match prev {
            Some(true) => mean < 160.,
            Some(false) => mean < 138.,
            None => mean < 149.,
        };
        self.last_dark.borrow_mut().insert(bucket, dark);
        Some((dark, var.sqrt() > 48.))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &self,
        c: &Canvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        s: &Value,
    ) -> Option<bool> {
        self.paint_inner(c, x, y, w, h, r, s, r <= 0.).map(|(dark, _)| dark)
    }

    /// 专供顶栏间隙填充玻璃（受 `GlassGapFill` 比例控制）。
    #[allow(clippy::too_many_arguments)]
    pub fn paint_gap(
        &self,
        c: &Canvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Value,
    ) -> Option<bool> {
        self.paint_inner(c, x, y, w, h, 0., s, true).map(|(dark, _)| dark)
    }

    /// 渲染玻璃切片并返回 `(dark, high_variance)`（贴边整条模式 `r=0` 不受 `GlassGapFill` 归零影响）。
    #[allow(clippy::too_many_arguments)]
    pub fn paint_ex(
        &self,
        c: &Canvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        s: &Value,
    ) -> Option<(bool, bool)> {
        self.paint_inner(c, x, y, w, h, r, s, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_inner(
        &self,
        c: &Canvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        s: &Value,
        apply_gap_fill: bool,
    ) -> Option<(bool, bool)> {
        let spec = self.spec?;
        if w <= 0. || h <= 0. || self.frame.body.is_empty() {
            return None;
        }
        if spec.width() != (c.dib.size.cx as usize).div_ceil(2)
            || spec.height() != (c.dib.size.cy as usize).div_ceil(2)
        {
            return None;
        }
        let mut style = if c.acrylic {
            // 解放主弹窗的真·液态玻璃：开启液态玻璃时赋予克制折射与边缘折光。
            if s["PillMaterial"] == 4 {
                Style {
                    blur: 32.,
                    tint: 0,
                    amount: 0.,
                    opacity: 0.92,
                    lens: 0.24,
                    rim: 0.38,
                    chroma: 0.14,
                    lift: 0.08,
                }
            } else {
                Style {
                    blur: 34.,
                    tint: 0,
                    amount: 0.,
                    opacity: 0.90,
                    lens: 0.,
                    rim: 0.18,
                    chroma: 0.,
                    lift: 0.,
                }
            }
        } else {
            Style::new(s)
        };
        if apply_gap_fill {
            style.opacity *= fraction(s, "GlassGapFill", 0.)
        }
        if style.opacity <= 0. {
            return None;
        }
        let density = if c.acrylic {
            (c.dpi * 0.65).clamp(0.5, 1.25)
        } else {
            c.dpi.clamp(0.75, 2.0)
        };
        let width = (w * density).ceil() as u32;
        let height = (h * density).ceil() as u32;
        if u64::from(width) * u64::from(height) > 16_000_000 {
            return None;
        }
        let shape = Shape {
            x,
            y,
            w,
            h,
            r,
            style,
            scale: c.dpi * 0.5,
            width,
            height,
        };
        let mut cache = self.cache.borrow_mut();
        let index = if let Some(idx) = cache.iter().position(|t| t.shape == shape) {
            idx
        } else {
            if cache.len() >= 64 {
                cache.clear()
            }
            let bucket = (x / 16.).round() as i32;
            let prev = self.last_dark.borrow().get(&bucket).copied();
            let mut bytes = Vec::new();
            // M4 阶段1止血：使用 `frame_key = (hwnd_hash ^ revision)` 整帧单次上传、单次 Kawase 模糊！
            let frame_key = (spec.hwnd as u64).rotate_left(17) ^ self.revision.max(1);
            let gpu_rendered = if s["GpuAccel"] != false
                && shape.style.lens > 0.
                && width >= 32
                && height >= 24
                && self.frame.width > 0
                && self.frame.height > 0
            {
                let src_w = self.frame.width as u32;
                let src_h = self.frame.height as u32;
                let sharp_bytes: &[u8] = unsafe {
                    std::slice::from_raw_parts(
                        self.frame.sharp.as_ptr().cast::<u8>(),
                        self.frame.sharp.len() * 4,
                    )
                };
                let edge = (shape.r.min(w * 0.5).min(h * 0.5).max(0.) * 0.53).clamp(3., 13.);
                let [tb, tg, tr, _] = shape.style.tint.to_le_bytes();
                let uniforms = crate::render_gpu::GlassUniforms {
                    rect_size_radius_edge: [w, h, shape.r.min(w * 0.5).min(h * 0.5).max(0.), edge],
                    uv_origin_extent: [
                        (x * shape.scale) / src_w as f32,
                        (y * shape.scale) / src_h as f32,
                        (w * shape.scale) / src_w as f32,
                        (h * shape.scale) / src_h as f32,
                    ],
                    tint_rgb_amount: [
                        tr as f32 / 255.,
                        tg as f32 / 255.,
                        tb as f32 / 255.,
                        shape.style.amount,
                    ],
                    optics: [
                        shape.style.opacity,
                        shape.style.lens,
                        shape.style.rim,
                        shape.style.chroma,
                    ],
                    extra: [
                        shape.style.lift,
                        shape.scale,
                        src_w as f32,
                        src_h as f32,
                    ],
                };
                crate::render_gpu::with_engine(|eng| {
                    eng.render_liquid_glass_keyed(
                        frame_key,
                        sharp_bytes,
                        src_w,
                        src_h,
                        shape.style.blur * c.dpi.max(0.5),
                        width,
                        height,
                        uniforms,
                        &mut bytes,
                    )
                    .is_ok()
                })
                .unwrap_or(false)
            } else {
                false
            };
            let (dark, high_variance) = if gpu_rendered && bytes.len() == width as usize * height as usize * 4 {
                let mut sum = 0u64;
                let mut sum_sq = 0u64;
                let mut cnt = 0u64;
                let step = (bytes.len() / 4 / 64).max(1);
                for p in bytes.chunks_exact(4).step_by(step) {
                    if p[3] >= 64 {
                        let inv = 255. / p[3] as f32;
                        let l = ((p[0] as f32 * 0.07 + p[1] as f32 * 0.72 + p[2] as f32 * 0.21) * inv)
                            .clamp(0., 255.) as u64;
                        sum += l;
                        sum_sq += l * l;
                        cnt += 1;
                    }
                }
                let mean = sum as f32 / cnt.max(1) as f32;
                let var = (sum_sq as f32 / cnt.max(1) as f32 - mean * mean).max(0.);
                let dark = match prev {
                    Some(true) => mean < 160.,
                    Some(false) => mean < 138.,
                    None => mean < 149.,
                };
                (dark, var.sqrt() > 48.)
            } else {
                self.frame.render_ex(shape, prev, &mut bytes)
            };
            self.last_dark.borrow_mut().insert(bucket, dark);
            // 按几何槽位复用稳定 bitmap_id，配合 ver=self.revision 走 D2D CopyFromMemory 原地零分配复用！
            let slot_key = ((x.round() as i32 as u64) & 0xffff)
                | (((y.round() as i32 as u64) & 0xffff) << 16)
                | ((u64::from(width) & 0xffff) << 32)
                | ((u64::from(height) & 0xffff) << 48);
            let mut slots = self.slot_ids.borrow_mut();
            if slots.len() >= 96 {
                slots.clear();
            }
            let stable_id = *slots
                .entry(slot_key)
                .or_insert_with(crate::draw::next_bitmap_id);
            let next_ver = self.tile_ver.get().wrapping_add(1).max(1);
            self.tile_ver.set(next_ver);
            cache.push(Tile {
                id: stable_id,
                ver: next_ver,
                shape,
                bytes,
                dark,
                high_variance,
            });
            cache.len() - 1
        };
        let tile = &cache[index];
        c.composite_cached(
            tile.id,
            tile.ver,
            &tile.bytes,
            width,
            height,
            x,
            y,
            w,
            h,
            if c.acrylic { self.fade_in } else { 1. },
        );
        Some((tile.dark, tile.high_variance))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blur_preserves_flat_color_and_odd_dimensions() {
        for (w, h) in [(1, 1), (21, 9), (2, 35)] {
            let src = vec![[111, 61, 248, 255]; w * h];
            let mut dest = vec![[0; 4]; w * h];
            blur_rows(&src, &mut dest, w, h, 15);
            assert_eq!(src, dest);
        }
    }
    #[test]
    fn pill_alpha_is_premultiplied_and_corners_click_through() {
        let style = Style::new(&json!({"PillMaterial":4,"GlassOpacity":0.5}));
        let mut frame = Frame::default();
        let spec = Spec {
            hwnd: 0,
            area: RECT {
                left: 0,
                top: 0,
                right: 80,
                bottom: 40,
            },
            mode: Mode::Wallpaper,
            blur: 5,
            fade: 0,
            skip_cpu_blur: false,
        };
        frame.prepare(spec, &[[22, 34, 45, 255]; 800], &mut Vec::new());
        let shape = Shape {
            x: 0.,
            y: 0.,
            w: 80.,
            h: 40.,
            r: 20.,
            style,
            scale: 0.5,
            width: 80,
            height: 40,
        };
        let mut pixels = Vec::new();
        assert!(frame.render(shape, None, &mut pixels));
        assert_eq!(&pixels[..4], &[0; 4]);
        assert_eq!(pixels[(20 * 80 + 40) * 4 + 3], 128);
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3].iter().all(|&x| x <= p[3]))
        );
    }
    #[test]
    fn brightness_hysteresis_prevents_flicker_near_threshold() {
        let style = Style::new(&json!({"PillMaterial":3,"GlassOpacity":1.0,"GlassTintOpacity":0.0}));
        let mut frame = Frame::default();
        let spec = Spec {
            hwnd: 0,
            area: RECT {
                left: 0,
                top: 0,
                right: 40,
                bottom: 40,
            },
            mode: Mode::Wallpaper,
            blur: 0,
            fade: 0,
            skip_cpu_blur: false,
        };
        // 亮度 150 落在滞回带 [138, 160) 内：原为暗保持暗，原为亮保持亮。
        frame.prepare(spec, &[[150, 150, 150, 255]; 400], &mut Vec::new());
        let shape = Shape {
            x: 0.,
            y: 0.,
            w: 40.,
            h: 40.,
            r: 10.,
            style,
            scale: 0.5,
            width: 40,
            height: 40,
        };
        let mut buf = Vec::new();
        assert!(frame.render(shape, Some(true), &mut buf));
        assert!(!frame.render(shape, Some(false), &mut buf));
    }
    #[test]
    fn custom_frost_midpoint_preserves_requested_blur() {
        let style = Style::new(
            &json!({"PillMaterial":4,"GlassStyle":2,"GlassFrost":0.5,"GlassBlurRadius":32.0}),
        );
        assert_eq!(style.blur, 32.);
    }
}
