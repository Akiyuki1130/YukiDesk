//! Direct2D 软件目标直接写入预乘 BGRA 位图。分层窗口使用真实像素的 alpha 做命中测试。
//! 画布、画笔及 DirectWrite 格式在同一窗口的各帧之间复用。
#![allow(clippy::too_many_arguments)]
use std::{cell::RefCell, collections::HashMap};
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
type Formats = RefCell<HashMap<(u32, bool, bool, bool), IDWriteTextFormat>>;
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
    pub dib: Dib,
    rt: ID2D1DCRenderTarget,
    write: IDWriteFactory,
    brush: ID2D1SolidColorBrush,
    formats: Formats,
}
impl Canvas {
    pub fn new(width: i32, height: i32, dpi: f32) -> Result<Self> {
        unsafe {
            let dib = Dib::new(width, height)?;
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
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
            let write = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let brush = rt.CreateSolidColorBrush(&color(0, 1.), None)?;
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
                dib,
                rt,
                write,
                brush,
                formats: Default::default(),
            };
            c.theme(true);
            Ok(c)
        }
    }
    pub fn theme(&mut self, dark: bool) {
        (
            self.bg,
            self.card,
            self.fg,
            self.sub,
            self.accent,
            self.line,
        ) = if dark {
            (0x1d1d21, 0x2a292e, 0xfff9f4, 0xbfb9b9, 0xffb995, 0x413d42)
        } else {
            (0xf8f6f4, 0xffffff, 0x302928, 0x746a68, 0xa74622, 0xeae2de)
        };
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
    fn ink(&self, c: u32, a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(c, a)) };
        &self.brush
    }
    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        self.tint(x, y, w, h, r, c, 1.)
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
        unsafe {
            self.rt.DrawLine(
                Vector2 { X: x, Y: y },
                Vector2 { X: x2, Y: y2 },
                self.ink(c, 1.),
                width,
                None,
            )
        }
    }
    pub fn text(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, b: bool) {
        self.label(s, x, y, w, h, size, c, b, false, false)
    }
    pub fn center(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32, b: bool) {
        self.label(s, x, y, w, h, size, c, b, true, false)
    }
    pub fn icon(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, c: u32) {
        if s == "\u{e838}" {
            // 统一文件夹轮廓，避免系统图标字体在不同 Windows 版本中切换字形。
            let x = x + (w - size) * 0.5;
            let y = y + (h - size) * 0.5;
            let d = size / 20.;
            self.border(x + d, y + 5. * d, 18. * d, 12. * d, 2. * d, c, 1., 1.5 * d);
            self.stroke(x + d, y + 7. * d, x + d, y + 3. * d, 1.5 * d, c);
            self.stroke(x, y + 3. * d, x + 7. * d, y + 3. * d, 1.5 * d, c);
            self.stroke(x + 6.7 * d, y + 3. * d, x + 9.3 * d, y + 5. * d, 1.5 * d, c);
            return;
        }
        self.label(s, x, y, w, h, size, c, false, true, true)
    }
    fn label(
        &self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        c: u32,
        b: bool,
        center: bool,
        icon: bool,
    ) {
        if s.is_empty() || w <= 0. || h <= 0. {
            return;
        }
        unsafe {
            let mut formats = self.formats.borrow_mut();
            let key = (size.to_bits(), b, center, icon);
            if let std::collections::hash_map::Entry::Vacant(e) = formats.entry(key) {
                let Ok(f) = self.write.CreateTextFormat(
                    if icon {
                        w!("Segoe MDL2 Assets")
                    } else {
                        w!("Microsoft YaHei UI")
                    },
                    None,
                    if b {
                        DWRITE_FONT_WEIGHT_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                ) else {
                    return;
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
            self.rt.DrawText(
                &text,
                &formats[&key],
                &rect(x, y, w, h),
                self.ink(c, 1.),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
    pub fn image(&self, bytes: &[u8], width: u32, height: u32, x: f32, y: f32, w: f32, h: f32) {
        self.composite(bytes, width, height, x, y, w, h, 1.)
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
