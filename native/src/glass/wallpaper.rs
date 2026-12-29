//! 按当前显示器定位壁纸，转为半分辨率后全局缓存整屏平面，顶栏与所有面板共享零解码切片。
use super::{Pixel, Spec};
use std::{
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Win32::{
        Foundation::{GENERIC_READ, POINT, RECT},
        Graphics::{Gdi::*, Imaging::*},
        System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PWSTR, Result},
};

static WALLPAPER_EPOCH: AtomicU64 = AtomicU64::new(1);
static WALLPAPER_WAKE_HWND: AtomicIsize = AtomicIsize::new(0);
static ASYNC_DECODING: AtomicBool = AtomicBool::new(false);
static DOMINANT_CACHE: LazyLock<Mutex<Option<(u64, RECT, u32)>>> =
    LazyLock::new(|| Mutex::new(None));

pub(super) fn set_wake(hwnd: windows::Win32::Foundation::HWND) {
    WALLPAPER_WAKE_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
}

pub(super) fn current_epoch() -> u64 {
    WALLPAPER_EPOCH.load(Ordering::Relaxed)
}

pub(super) fn notify_changed() {
    WALLPAPER_EPOCH.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut dom) = DOMINANT_CACHE.lock() {
        *dom = None;
    }
    if let Ok(mut planes) = PLANE_CACHE.lock() {
        planes.clear();
    }
}

/// 若缓存缺失则在低优先级后台线程异步解码主屏壁纸并唤醒 UI，快照 `start_epoch` 防止换壁纸竞态覆写旧主色。
fn schedule_async_decode(primary: RECT) {
    if ASYNC_DECODING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let start_epoch = WALLPAPER_EPOCH.load(Ordering::Acquire);
    let spawned = std::thread::Builder::new()
        .name("YukiDesk WallpaperWarm".into())
        .spawn(move || {
            let init = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            }
            .is_ok();
            let mut desktop = None;
            let mut wic = None;
            let bg = Background::detect(primary, &mut desktop);
            let plane = shared_plane(&bg, &mut wic);
            let still_fresh = WALLPAPER_EPOCH.load(Ordering::Acquire) == start_epoch;
            if still_fresh && !plane.pixels.is_empty() {
                let bytes: &[u8] = unsafe {
                    std::slice::from_raw_parts(
                        plane.pixels.as_ptr().cast::<u8>(),
                        plane.pixels.len() * 4,
                    )
                };
                let rgb = crate::draw::dominant_color(bytes, plane.width as u32, plane.height as u32);
                if WALLPAPER_EPOCH.load(Ordering::Acquire) == start_epoch
                    && let Ok(mut dom) = DOMINANT_CACHE.lock()
                {
                    *dom = Some((start_epoch, primary, rgb));
                }
            } else if !still_fresh {
                // 解码期间发生了新壁纸切换：清理可能刚写入的过期平面缓存并重排一次
                if let Ok(mut planes) = PLANE_CACHE.lock() {
                    planes.clear();
                }
            }
            drop(desktop);
            drop(wic);
            if init {
                unsafe {
                    windows::Win32::System::Com::CoUninitialize();
                }
            }
            ASYNC_DECODING.store(false, Ordering::Release);
            if !still_fresh {
                schedule_async_decode(primary);
                return;
            }
            let wake = WALLPAPER_WAKE_HWND.load(Ordering::Relaxed);
            if wake != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(windows::Win32::Foundation::HWND(wake as _)),
                        crate::WM_WAKE,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
        });
    if spawned.is_err() {
        ASYNC_DECODING.store(false, Ordering::Release);
    }
}

/// 从主屏半分辨率壁纸缓存提取和谐强调主色（零主线程解码阻塞，按 WALLPAPER_EPOCH 精确缓存）。
pub(super) fn dominant_color() -> Option<u32> {
    let primary = crate::os::primary();
    let epoch = WALLPAPER_EPOCH.load(Ordering::Relaxed);
    if let Ok(dom) = DOMINANT_CACHE.lock()
        && let Some((e, mon, rgb)) = *dom
        && e == epoch
        && mon == primary
    {
        return Some(rgb);
    }
    let cached_plane = PLANE_CACHE
        .lock()
        .ok()
        .and_then(|c| c.iter().find(|p| rect_contains(p.bg.monitor, primary)).cloned());
    let Some(plane) = cached_plane else {
        schedule_async_decode(primary);
        return None;
    };
    if plane.pixels.is_empty() {
        return None;
    }
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(plane.pixels.as_ptr().cast::<u8>(), plane.pixels.len() * 4)
    };
    let rgb = crate::draw::dominant_color(bytes, plane.width as u32, plane.height as u32);
    if let Ok(mut dom) = DOMINANT_CACHE.lock() {
        *dom = Some((epoch, primary, rgb));
    }
    Some(rgb)
}

/// 从主屏缓存壁纸切出顶边缩略区域（BGRA, w×h），供设置页真实壁纸光学预览舞台使用（绝不阻塞主线程）。
pub(super) fn preview_slice(w: u32, h: u32) -> Option<Vec<u8>> {
    let primary = crate::os::primary();
    let cached_plane = PLANE_CACHE
        .lock()
        .ok()
        .and_then(|c| c.iter().find(|p| rect_contains(p.bg.monitor, primary)).cloned());
    let Some(plane) = cached_plane else {
        schedule_async_decode(primary);
        return None;
    };
    if plane.width <= 0 || plane.height <= 0 || plane.pixels.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let pw = plane.width as usize;
    let ph = plane.height as usize;
    // 兼容跨区 (Span) 壁纸：按主屏在虚拟桌面平面的偏移裁剪出主屏区域。
    let mon_ox = ((primary.left - plane.bg.monitor.left).max(0) as usize / 2).min(pw.saturating_sub(1));
    let mon_oy = ((primary.top - plane.bg.monitor.top).max(0) as usize / 2).min(ph.saturating_sub(1));
    let mon_w = (((primary.right - primary.left).max(1) as usize).div_ceil(2))
        .min(pw - mon_ox)
        .max(1);
    let mon_h = (((primary.bottom - primary.top).max(1) as usize).div_ceil(2))
        .min(ph - mon_oy)
        .max(1);
    let mut out = vec![0u8; w as usize * h as usize * 4];
    // 采样主屏顶部的宽幅区域（高度取主屏壁纸顶部 35% 保持顶栏真实透底观感）。
    let src_h = (mon_h * 35 / 100).max(1);
    for y in 0..h as usize {
        let sy = (mon_oy + y * src_h / h as usize).min(ph - 1);
        for x in 0..w as usize {
            let sx = (mon_ox + x * mon_w / w as usize).min(pw - 1);
            let p = plane.pixels[sy * pw + sx];
            let o = (y * w as usize + x) * 4;
            out[o..o + 4].copy_from_slice(&[p[0], p[1], p[2], 255]);
        }
    }
    Some(out)
}

#[derive(Clone, PartialEq)]
struct Background {
    monitor: RECT,
    path: PathBuf,
    color: Pixel,
    position: DESKTOP_WALLPAPER_POSITION,
    modified: Option<SystemTime>,
}

struct DecodedPlane {
    bg: Background,
    width: i32,
    height: i32,
    pixels: Vec<Pixel>,
}

static PLANE_CACHE: LazyLock<Mutex<Vec<Arc<DecodedPlane>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn unbox_text(s: PWSTR) -> String {
    if s.is_null() {
        return String::new();
    }
    unsafe {
        let text = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0.cast()));
        text
    }
}

fn bgr(color: u32) -> Pixel {
    let [r, g, b, _] = color.to_le_bytes();
    [b, g, r, 255]
}

fn rect_contains(outer: RECT, inner: RECT) -> bool {
    inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

impl Background {
    fn detect(area: RECT, cached_desktop: &mut Option<IDesktopWallpaper>) -> Self {
        unsafe {
            let center = POINT {
                x: (area.left + area.right) / 2,
                y: (area.top + area.bottom) / 2,
            };
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(
                MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            );
            let mut result = Self {
                monitor: monitor.rcMonitor,
                path: PathBuf::new(),
                color: bgr(GetSysColor(COLOR_DESKTOP)),
                position: DWPOS_FILL,
                modified: None,
            };
            if cached_desktop.is_none() {
                *cached_desktop =
                    CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
                        .ok();
            }
            let mut desktop_ok = false;
            if let Some(desktop) = cached_desktop.as_ref()
                && let Ok(count) = desktop.GetMonitorDevicePathCount()
            {
                desktop_ok = true;
                if let Ok(c) = desktop.GetBackgroundColor() {
                    result.color = bgr(c.0)
                }
                result.position = desktop.GetPosition().unwrap_or(DWPOS_FILL);
                for i in 0..count {
                    let Ok(name) = desktop.GetMonitorDevicePathAt(i) else {
                        continue;
                    };
                    let name = HSTRING::from(unbox_text(name));
                    if desktop.GetMonitorRECT(&name).ok() == Some(monitor.rcMonitor)
                        && let Ok(path) = desktop.GetWallpaper(&name)
                    {
                        result.path = PathBuf::from(unbox_text(path));
                        break;
                    }
                }
                if result.position == DWPOS_SPAN {
                    let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    result.monitor = RECT {
                        left: x,
                        top: y,
                        right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                        bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
                    };
                }
            }
            if !desktop_ok {
                *cached_desktop = None;
                let mut path = [0u16; 1024];
                if SystemParametersInfoW(
                    SPI_GETDESKWALLPAPER,
                    path.len() as u32,
                    Some(path.as_mut_ptr().cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok()
                {
                    result.path =
                        PathBuf::from(String::from_utf16_lossy(&path).trim_end_matches('\0'));
                }
            }
            if !result.path.as_os_str().is_empty() {
                result.modified = std::fs::metadata(&result.path)
                    .ok()
                    .and_then(|m| m.modified().ok());
            }
            result
        }
    }

    fn scaled(&self, w: u32, h: u32) -> (i32, i32) {
        let dw = (self.monitor.right - self.monitor.left) as f64;
        let dh = (self.monitor.bottom - self.monitor.top) as f64;
        let (w, h) = (w.max(1) as f64, h.max(1) as f64);
        let factor = match self.position {
            DWPOS_CENTER | DWPOS_TILE => 1.,
            DWPOS_STRETCH => return ((dw / 2.).ceil() as i32, (dh / 2.).ceil() as i32),
            DWPOS_FIT => (dw / w).min(dh / h),
            _ => (dw / w).max(dh / h),
        };
        (
            (w * factor * 0.5).round().max(1.) as i32,
            (h * factor * 0.5).round().max(1.) as i32,
        )
    }

    fn decode_plane(&self, cached_wic: &mut Option<IWICImagingFactory>) -> Result<DecodedPlane> {
        let width = ((self.monitor.right - self.monitor.left).max(1) as usize).div_ceil(2) as i32;
        let height = ((self.monitor.bottom - self.monitor.top).max(1) as usize).div_ceil(2) as i32;
        let mut dst = vec![self.color; (width as usize).saturating_mul(height as usize)];
        if self.path.as_os_str().is_empty() || dst.len() > 32_000_000 {
            return Ok(DecodedPlane {
                bg: self.clone(),
                width,
                height,
                pixels: dst,
            });
        }
        crate::draw::perf::WALLPAPER_DECODES.fetch_add(1, Ordering::Relaxed);
        unsafe {
            if cached_wic.is_none() {
                *cached_wic =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            }
            let factory = match cached_wic.as_ref() {
                Some(f) => f,
                None => {
                    return Ok(DecodedPlane {
                        bg: self.clone(),
                        width,
                        height,
                        pixels: dst,
                    });
                }
            };
            let path = HSTRING::from(self.path.as_os_str());
            let decoder = factory.CreateDecoderFromFilename(
                &path,
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?;
            let source = decoder.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            source.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 || w as u64 * h as u64 > 160_000_000 {
                return Ok(DecodedPlane {
                    bg: self.clone(),
                    width,
                    height,
                    pixels: dst,
                });
            }
            let (sw, sh) = self.scaled(w, h);
            if sw <= 0 || sh <= 0 || sw > 65536 || sh > 65536 {
                return Ok(DecodedPlane {
                    bg: self.clone(),
                    width,
                    height,
                    pixels: dst,
                });
            }
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(
                &source,
                sw as u32,
                sh as u32,
                WICBitmapInterpolationModeLinear,
            )?;
            let pixels = factory.CreateFormatConverter()?;
            pixels.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.,
                WICBitmapPaletteTypeCustom,
            )?;
            if self.position == DWPOS_TILE {
                let mut row = vec![0; sw as usize * 4];
                for j in 0..height {
                    let region = WICRect {
                        X: 0,
                        Y: j.rem_euclid(sh),
                        Width: sw,
                        Height: 1,
                    };
                    pixels.CopyPixels(&region, sw as u32 * 4, &mut row)?;
                    for i in 0..width {
                        let idx = i.rem_euclid(sw) as usize * 4;
                        let p = &row[idx..idx + 4];
                        let c = &mut dst[(j * width + i) as usize];
                        if p[3] == 255 {
                            c.copy_from_slice(p);
                        } else {
                            for k in 0..3 {
                                c[k] = p[k].saturating_add(
                                    ((255 - p[3]) as u16 * c[k] as u16 / 255) as u8,
                                );
                            }
                        }
                    }
                }
            } else {
                let x = -((self.monitor.right - self.monitor.left) / 2 - sw) / 2;
                let y = -((self.monitor.bottom - self.monitor.top) / 2 - sh) / 2;
                let region = WICRect {
                    X: x.max(0),
                    Y: y.max(0),
                    Width: (x + width).min(sw) - x.max(0),
                    Height: (y + height).min(sh) - y.max(0),
                };
                if region.Width > 0 && region.Height > 0 {
                    let offset = ((region.Y - y) * width + (region.X - x)) as usize;
                    let stride = region.Width as usize * 4;
                    let mut buf = vec![0; stride * region.Height as usize];
                    pixels.CopyPixels(&region, stride as u32, &mut buf)?;
                    for (source, dest) in buf
                        .chunks_exact(stride)
                        .zip(dst[offset..].chunks_mut(width as usize))
                    {
                        for (p, c) in source.as_chunks::<4>().0.iter().zip(dest) {
                            if p[3] == 255 {
                                c.copy_from_slice(p)
                            } else {
                                for k in 0..3 {
                                    c[k] = p[k].saturating_add(
                                        ((255 - p[3]) as u16 * c[k] as u16 / 255) as u8,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(DecodedPlane {
            bg: self.clone(),
            width,
            height,
            pixels: dst,
        })
    }
}

impl DecodedPlane {
    fn slice(&self, spec: Spec, dst: &mut Vec<Pixel>) {
        let w = spec.width();
        let h = spec.height();
        dst.resize(w * h, self.bg.color);
        dst.fill(self.bg.color);
        let ox = (spec.area.left - self.bg.monitor.left) / 2;
        let oy = (spec.area.top - self.bg.monitor.top) / 2;
        let pw = self.width;
        let ph = self.height;
        if pw <= 0 || ph <= 0 {
            return;
        }
        let src_x0 = ox.max(0).min(pw);
        let src_x1 = (ox + w as i32).max(0).min(pw);
        let src_y0 = oy.max(0).min(ph);
        let src_y1 = (oy + h as i32).max(0).min(ph);
        if src_x1 <= src_x0 || src_y1 <= src_y0 {
            return;
        }
        let copy_w = (src_x1 - src_x0) as usize;
        let dst_x0 = (src_x0 - ox) as usize;
        for sy in src_y0..src_y1 {
            let dy = (sy - oy) as usize;
            let src_off = sy as usize * pw as usize + src_x0 as usize;
            let dst_off = dy * w + dst_x0;
            dst[dst_off..dst_off + copy_w]
                .copy_from_slice(&self.pixels[src_off..src_off + copy_w]);
        }
    }
}

fn shared_plane(bg: &Background, cached_wic: &mut Option<IWICImagingFactory>) -> Arc<DecodedPlane> {
    let epoch_before = WALLPAPER_EPOCH.load(Ordering::Acquire);
    if let Ok(cache) = PLANE_CACHE.lock()
        && let Some(hit) = cache.iter().find(|p| p.bg == *bg)
    {
        return hit.clone();
    }
    let plane = Arc::new(bg.decode_plane(cached_wic).unwrap_or_else(|_| {
        let width = ((bg.monitor.right - bg.monitor.left).max(1) as usize).div_ceil(2) as i32;
        let height = ((bg.monitor.bottom - bg.monitor.top).max(1) as usize).div_ceil(2) as i32;
        DecodedPlane {
            bg: bg.clone(),
            width,
            height,
            pixels: vec![bg.color; (width as usize).saturating_mul(height as usize)],
        }
    }));
    // 解码期间若发生壁纸切换，跳过回写缓存避免旧壁纸污染新缓存。
    if WALLPAPER_EPOCH.load(Ordering::Acquire) == epoch_before
        && let Ok(mut cache) = PLANE_CACHE.lock()
    {
        cache.retain(|p| p.bg.monitor != bg.monitor);
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push(plane.clone());
    }
    plane
}

#[derive(Default)]
pub(super) struct Wallpaper {
    plane: Option<Arc<DecodedPlane>>,
    desktop: Option<IDesktopWallpaper>,
    wic: Option<IWICImagingFactory>,
    area: Option<RECT>,
    pixels: Vec<Pixel>,
    old: Vec<Pixel>,
    transition: Option<Instant>,
    checked: Option<Instant>,
    epoch: u64,
}

impl Wallpaper {
    pub fn read(&mut self, spec: Spec, out: &mut Vec<Pixel>) -> bool {
        let moved = self.area != Some(spec.area);
        let epoch = WALLPAPER_EPOCH.load(Ordering::Relaxed);
        let same_monitor = self
            .plane
            .as_ref()
            .is_some_and(|p| rect_contains(p.bg.monitor, spec.area));
        let need_detect = !same_monitor
            || epoch != self.epoch
            || self
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(15));
        if need_detect {
            let bg = Background::detect(spec.area, &mut self.desktop);
            self.checked = Some(Instant::now());
            self.epoch = epoch;
            let bg_changed = self.plane.as_ref().is_none_or(|p| p.bg != bg);
            if moved || bg_changed {
                self.old.clear();
                self.transition = None;
                if !moved && bg_changed && spec.fade > 0 {
                    std::mem::swap(&mut self.old, &mut self.pixels);
                    self.transition = Some(Instant::now());
                }
                let plane = shared_plane(&bg, &mut self.wic);
                plane.slice(spec, &mut self.pixels);
                self.plane = Some(plane);
                self.area = Some(spec.area);
            }
        } else if moved && let Some(plane) = &self.plane {
            // 同屏移动面板（例如鼠标在顶栏模块间切换）：直接从内存共享平面切片，0 磁盘读取、0 WIC 解码。
            self.old.clear();
            self.transition = None;
            plane.slice(spec, &mut self.pixels);
            self.area = Some(spec.area);
        }
        out.clone_from(&self.pixels);
        if let Some(start) = self.transition {
            let t = start.elapsed().as_secs_f32() * 1000. / spec.fade.max(1) as f32;
            if t < 1. {
                let blend = t * t * (3. - 2. * t);
                for (src, dst) in self.old.iter().zip(out) {
                    for k in 0..3 {
                        dst[k] =
                            (src[k] as f32 * (1. - blend) + dst[k] as f32 * blend).round() as u8;
                    }
                }
                return true;
            }
            self.transition = None;
            self.old = Vec::new();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wallpaper_scaling_preserves_aspect_except_for_stretch() {
        let mut bg = Background {
            monitor: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            position: DWPOS_FILL,
            path: PathBuf::new(),
            color: [0; 4],
            modified: None,
        };
        assert_eq!(bg.scaled(512, 512), (960, 960));
        bg.position = DWPOS_FIT;
        assert_eq!(bg.scaled(512, 512), (540, 540));
        bg.position = DWPOS_STRETCH;
        assert_eq!(bg.scaled(512, 512), (960, 540));
    }
}
