//! 玻璃只在窗口可见且需要新采样时唤醒工作线程。绘制线程只取已完成的帧，
//! 不等待显卡、壁纸解码或窗口采集。取色和折射使用同一帧，避免文字与背景错位。
mod capture;
mod wallpaper;

use crate::draw::Canvas;
use serde_json::Value;
use std::{
    cell::RefCell,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};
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
struct Frame {
    sharp: Vec<Pixel>,
    body: Vec<Pixel>,
    width: usize,
    height: usize,
}

impl Frame {
    fn prepare(&mut self, spec: Spec, pixels: &[Pixel], scratch: &mut Vec<Pixel>) {
        self.width = spec.width();
        self.height = spec.height();
        self.sharp.clear();
        self.sharp.extend_from_slice(pixels);
        self.body.clear();
        self.body.extend_from_slice(pixels);
        if spec.blur != 0 {
            scratch.resize(pixels.len(), [0; 4]);
            for _ in 0..3 {
                blur_rows(&self.body, scratch, self.width, self.height, spec.blur);
                blur_rows(scratch, &mut self.body, self.height, self.width, spec.blur);
            }
        }
    }

    fn index(&self, x: f32, y: f32) -> usize {
        let col = (x as usize).min(self.width - 1);
        let row = (y as usize).min(self.height - 1);
        row * self.width + col
    }

    fn render(&self, shape: Shape, bytes: &mut Vec<u8>) -> bool {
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
        let mut brightness = 0u64;
        let mut count = 0u64;
        bytes.clear();
        bytes.resize(width as usize * height as usize * 4, 0);
        for (j, row) in bytes.chunks_exact_mut(width as usize * 4).enumerate() {
            let py = (j as f32 + 0.5) * dy;
            let sy = (y + py) * scale;
            let vy = py - cy;
            let qy = vy.abs() - cy + r;
            for (i, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let px = (i as f32 + 0.5) * dx;
                let sx = (x + px) * scale;
                let vx = px - cx;
                let qx = vx.abs() - cx + r;
                // 圆角矩形到边界的有符号距离和法线。仅轮廓附近进行折射。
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
                let body = self.body[self.index(sx, sy)];
                let mut sample = body;
                let mut weight = 0.;
                let mut rim = 0.;
                if distance < edge && r > 0. {
                    let t = (1. - distance.max(0.) / edge).powi(2);
                    if style.lens > 0. {
                        let offset = t * style.lens * scale * edge * 1.55;
                        let (u, v) = (sx - nx * offset, sy - ny * offset);
                        sample = self.sharp[self.index(u, v)];
                        if style.chroma > 0. {
                            let d = style.chroma * t * scale * 2.;
                            sample[0] = self.sharp[self.index(u + nx * d, v + ny * d)][0];
                            sample[2] = self.sharp[self.index(u - nx * d, v - ny * d)][2];
                        }
                        weight = t * style.lens;
                    }
                    rim = t * t * style.rim * (0.34 - 0.16 * nx - 0.24 * ny);
                }
                let light = style.lift * 0.29 + rim;
                for channel in 0..3 {
                    let c = body[channel] as f32 * (1. - weight) + sample[channel] as f32 * weight;
                    let c = c * (1. - style.amount) + tint[channel] as f32 * style.amount;
                    let c = c + (255. - c) * light;
                    pixel[channel] = (c * alpha + 0.5) as u8;
                }
                pixel[3] = (255. * alpha + 0.5) as u8;
                brightness += body[0] as u64 * 7 + body[1] as u64 * 72 + body[2] as u64 * 21;
                count += 100;
            }
        }
        let base = brightness as f32 / count.max(1) as f32;
        let tint = tint[0] as f32 * 0.07 + tint[1] as f32 * 0.72 + tint[2] as f32 * 0.21;
        let luma = base * (1. - style.amount) + tint * style.amount;
        luma + (255. - luma) * style.lift * 0.29 < 149.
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
    shape: Shape,
    bytes: Vec<u8>,
    dark: bool,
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
    cache: RefCell<Vec<Tile>>,
}

impl Glass {
    // 切换面板保留采集线程和窗口属性，不跨位置复用旧画面。
    pub fn reopen(&mut self) {
        self.spec = None;
        self.next = None;
        self.idle = 0;
        self.cache.get_mut().clear();
    }
    /// 调用者隐藏窗口或停用玻璃时释放实例，并在切换回纯色时恢复 WDA_NONE。
    pub fn sample(&mut self, hwnd: HWND, p: POINT, c: &Canvas, s: &Value, panel: bool) -> bool {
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
        let blur_radius = if panel { 34. } else { Style::new(s).blur };
        let blur = (blur_radius * c.dpi * 0.21).round().clamp(0., 80.) as usize;
        let spec = Spec {
            hwnd: key.0,
            area,
            mode,
            blur,
            fade: num(s, "WallpaperFadeDurationMs", 360.).clamp(0., 1200.) as u32,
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
        if self.spec == Some(spec) {
            if panel && s["FreezePanelGlass"] == true && !self.waiting {
                return changed;
            }
            if self.next.is_some_and(|t| now < t) {
                return changed;
            }
        }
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
            Style {
                blur: 34.,
                tint: 0,
                amount: 0.,
                opacity: 0.88,
                lens: 0.,
                rim: 0.12,
                chroma: 0.,
                lift: 0.,
            }
        } else {
            Style::new(s)
        };
        if r <= 0. {
            style.opacity *= fraction(s, "GlassGapFill", 0.)
        }
        if style.opacity <= 0. {
            return None;
        }
        let density = if c.acrylic {
            (c.dpi * 0.5).clamp(0.5, 1.)
        } else {
            c.dpi.clamp(0.75, 1.5)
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
            let mut bytes = Vec::new();
            let dark = self.frame.render(shape, &mut bytes);
            cache.push(Tile { shape, bytes, dark });
            cache.len() - 1
        };
        let tile = &cache[index];
        c.composite(
            &tile.bytes,
            width,
            height,
            x,
            y,
            w,
            h,
            if c.acrylic { self.fade_in } else { 1. },
        );
        Some(tile.dark)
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
        assert!(frame.render(shape, &mut pixels));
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
    fn custom_frost_midpoint_preserves_requested_blur() {
        let style = Style::new(
            &json!({"PillMaterial":4,"GlassStyle":2,"GlassFrost":0.5,"GlassBlurRadius":32.0}),
        );
        assert_eq!(style.blur, 32.);
    }
}
