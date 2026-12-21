//! 按当前显示器定位壁纸，转为半分辨率后只拷贝与顶栏或面板相交的区域。
use super::{Pixel, Spec};
use std::{
    path::PathBuf,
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

#[derive(Clone, PartialEq)]
struct Background {
    monitor: RECT,
    path: PathBuf,
    color: Pixel,
    position: DESKTOP_WALLPAPER_POSITION,
    modified: Option<SystemTime>,
}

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

impl Background {
    fn detect(area: RECT) -> Self {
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
            if let Ok(desktop) =
                CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
            {
                if let Ok(c) = desktop.GetBackgroundColor() {
                    result.color = bgr(c.0)
                }
                result.position = desktop.GetPosition().unwrap_or(DWPOS_FILL);
                for i in 0..desktop.GetMonitorDevicePathCount().unwrap_or(0) {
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
            } else {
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

    fn render(&self, spec: Spec, dst: &mut [Pixel]) -> Result<()> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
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
                return Ok(());
            }
            let (sw, sh) = self.scaled(w, h);
            if sw <= 0 || sh <= 0 || sw > 65536 || sh > 65536 {
                return Ok(());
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
            let width = spec.width() as i32;
            let height = spec.height() as i32;
            let ox = (spec.area.left - self.monitor.left) / 2;
            let oy = (spec.area.top - self.monitor.top) / 2;
            if self.position == DWPOS_TILE {
                let mut row = vec![0; sw as usize * 4];
                for j in 0..height {
                    let region = WICRect {
                        X: 0,
                        Y: (oy + j).rem_euclid(sh),
                        Width: sw,
                        Height: 1,
                    };
                    pixels.CopyPixels(&region, sw as u32 * 4, &mut row)?;
                    for i in 0..width {
                        let idx = (ox + i).rem_euclid(sw) as usize * 4;
                        dst[(j * width + i) as usize].copy_from_slice(&row[idx..idx + 4]);
                    }
                }
            } else {
                let x = ox - ((self.monitor.right - self.monitor.left) / 2 - sw) / 2;
                let y = oy - ((self.monitor.bottom - self.monitor.top) / 2 - sh) / 2;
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
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Wallpaper {
    background: Option<Background>,
    area: Option<RECT>,
    pixels: Vec<Pixel>,
    old: Vec<Pixel>,
    transition: Option<Instant>,
    checked: Option<Instant>,
}

impl Wallpaper {
    pub fn read(&mut self, spec: Spec, out: &mut Vec<Pixel>) -> bool {
        let moved = self.area != Some(spec.area);
        if moved
            || self
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            let bg = Background::detect(spec.area);
            self.checked = Some(Instant::now());
            if moved || self.background.as_ref() != Some(&bg) {
                self.old.clear();
                self.transition = None;
                if !moved && spec.fade > 0 {
                    std::mem::swap(&mut self.old, &mut self.pixels);
                    self.transition = Some(Instant::now());
                }
                self.pixels.resize(spec.width() * spec.height(), bg.color);
                self.pixels.fill(bg.color);
                if bg.render(spec, &mut self.pixels).is_err() {
                    self.pixels.fill(bg.color)
                }
                self.area = Some(spec.area);
                self.background = Some(bg);
            }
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
