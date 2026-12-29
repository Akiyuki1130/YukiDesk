//! 桌面模式优先 DXGI，失败时退回 GDI。截图兼容模式从当前 HWND 向下枚举
//! 参与合成的窗口，使用 Windows Graphics Capture 取景。两条路径仅回读相交条带。
use super::{Mode, Pixel, Spec, wallpaper::Wallpaper};
use crate::draw::Dib;
use std::time::{Duration, Instant};
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_FAIL, HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::*,
            Dwm::*,
            Dxgi::{Common::*, *},
            Gdi::*,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Error, Interface, Result, factory},
};

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}
fn width(r: RECT) -> i32 {
    r.right - r.left
}
fn height(r: RECT) -> i32 {
    r.bottom - r.top
}
fn local(r: RECT, b: RECT) -> RECT {
    RECT {
        left: r.left - b.left,
        right: r.right - b.left,
        top: r.top - b.top,
        bottom: r.bottom - b.top,
    }
}

fn is_mostly_black(pixels: &[Pixel], w: usize, h: usize) -> bool {
    if pixels.is_empty() || w == 0 || h == 0 || pixels.len() < w * h {
        return true;
    }
    // 避开外圈 15%（含窗口圆角 alpha==0 区域与独立胶囊缝隙），防止 WDA_EXCLUDEFROMCAPTURE 中心黑洞被边角像素放行。
    let x0 = (w * 15 / 100).min(w.saturating_sub(1));
    let x1 = (w - x0).max(x0 + 1).min(w);
    let y0 = (h * 15 / 100).min(h.saturating_sub(1));
    let y1 = (h - y0).max(y0 + 1).min(h);
    let mut total = 0usize;
    let mut black = 0usize;
    let step_y = ((y1 - y0) / 16).max(1);
    let step_x = ((x1 - x0) / 24).max(1);
    for y in (y0..y1).step_by(step_y) {
        let row = y * w;
        for x in (x0..x1).step_by(step_x) {
            let p = pixels[row + x];
            total += 1;
            if (p[0] | p[1] | p[2]) == 0 {
                black += 1;
            }
        }
    }
    total == 0 || black * 100 >= total * 92
}

#[derive(Default)]
pub(super) struct Source {
    pub pixels: Vec<Pixel>,
    spec: Option<Spec>,
    desktop: Option<Desktop>,
    gdi: Option<Dib>,
    wallpaper: Wallpaper,
    layers: Option<Layers>,
    failed: Option<Instant>,
    panel_valid: bool,
}

impl Source {
    pub(super) fn read(&mut self, spec: Spec) -> bool {
        let moved = self.spec.is_none_or(|old| {
            old.area != spec.area || old.hwnd != spec.hwnd || old.mode != spec.mode
        });
        if moved {
            self.spec = Some(spec);
            self.pixels.clear();
            self.layers = None;
            self.panel_valid = false;
            if spec.mode == Mode::Screen
                && let Some(d) = &mut self.desktop
                && intersect(spec.area, d.bounds) == Some(spec.area)
            {
                d.first = true;
                d.has_frame = false;
            } else {
                self.desktop = None;
            }
            self.gdi = None;
            self.failed = None;
        }
        let pw = spec.width();
        let ph = spec.height();
        // 短时面板优先读取当前矩形；若窗口显示后 GDI 因 WDA_EXCLUDEFROMCAPTURE 拍到中心黑洞，
        // 保留开窗前首帧真实底图而不闪跳壁纸或染黑。
        if spec.mode == Mode::Panel {
            let mut probe = Vec::new();
            if self.gdi_capture_into(spec, &mut probe).is_ok() && !is_mostly_black(&probe, pw, ph) {
                self.pixels = probe;
                self.panel_valid = true;
                return false;
            }
            if self.panel_valid && !self.pixels.is_empty() {
                return false;
            }
            self.pixels.clear();
        }
        if spec.mode == Mode::Screen {
            if self.desktop.is_none()
                && self
                    .failed
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
            {
                self.desktop = Desktop::new(spec.area).ok();
                if self.desktop.is_none() {
                    self.failed = Some(Instant::now())
                }
            }
            let mut dxgi_waiting = false;
            if let Some(desktop) = &mut self.desktop {
                match desktop.capture(spec, &mut self.pixels) {
                    Ok(()) if desktop.has_frame && !self.pixels.is_empty() => return false,
                    Ok(()) => {
                        dxgi_waiting = true;
                    }
                    Err(_) => {
                        self.desktop = None;
                        self.failed = Some(Instant::now())
                    }
                }
            }
            // GDI BitBlt 对带 WDA_EXCLUDEFROMCAPTURE 的窗口下方区域常返回中心黑洞，
            // 严格拦截后退回壁纸，同时保持 dxgi_waiting 直到 DXGI 采出首个真实屏幕帧。
            let mut probe = Vec::new();
            if self.gdi_capture_into(spec, &mut probe).is_ok() && !is_mostly_black(&probe, pw, ph) {
                self.pixels = probe;
                return dxgi_waiting;
            }
            self.pixels.clear();
            let fading = self.wallpaper.read(spec, &mut self.pixels);
            return dxgi_waiting || fading;
        }
        let fading = self.wallpaper.read(spec, &mut self.pixels);
        if spec.mode == Mode::Windows {
            let layers = self.layers.get_or_insert_with(Layers::default);
            return layers.compose(spec, &mut self.pixels) || fading;
        }
        fading
    }

    fn gdi_capture_into(&mut self, spec: Spec, out: &mut Vec<Pixel>) -> Result<()> {
        let a = spec.area;
        if self.gdi.is_none() {
            self.gdi = Some(Dib::new(width(a), height(a))?)
        }
        let dib = self.gdi.as_ref().unwrap();
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err(Error::from(E_FAIL));
            }
            let copied = BitBlt(
                dib.dc,
                0,
                0,
                width(a),
                height(a),
                Some(screen),
                a.left,
                a.top,
                SRCCOPY | CAPTUREBLT,
            );
            ReleaseDC(None, screen);
            copied?;
            let _ = GdiFlush();
        }
        downsample(
            dib.bytes(),
            width(a) as usize * 4,
            width(a) as usize,
            height(a) as usize,
            out,
            true,
        );
        Ok(())
    }
}

/// 2×2 Box Filter 抗锯齿下采样：消除软件窗口细字/细线跳行采样产生的混叠与拖动闪烁。
fn downsample(src: &[u8], stride: usize, w: usize, h: usize, out: &mut Vec<Pixel>, opaque: bool) {
    out.clear();
    if w == 0 || h == 0 {
        return;
    }
    let out_w = w.div_ceil(2);
    let out_h = h.div_ceil(2);
    out.reserve(out_w * out_h);
    for oy in 0..out_h {
        let y0 = oy * 2;
        let y1 = (y0 + 1).min(h - 1);
        let r0 = &src[y0 * stride..][..w * 4];
        let r1 = &src[y1 * stride..][..w * 4];
        let p0 = r0.as_chunks::<4>().0;
        let p1 = r1.as_chunks::<4>().0;
        for ox in 0..out_w {
            let x0 = ox * 2;
            let x1 = (x0 + 1).min(w - 1);
            let a = p0[x0];
            let b = p0[x1];
            let c = p1[x0];
            let d = p1[x1];
            let avg = |ch: usize| {
                ((a[ch] as u16 + b[ch] as u16 + c[ch] as u16 + d[ch] as u16 + 2) >> 2) as u8
            };
            out.push([
                avg(0),
                avg(1),
                avg(2),
                if opaque { 255 } else { avg(3) },
            ]);
        }
    }
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    stage: Option<(u32, u32, ID3D11Texture2D)>,
}

impl Gpu {
    fn new() -> Result<Self> {
        Self::on_adapter(None)
    }

    fn on_adapter(adapter: Option<&IDXGIAdapter>) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        Ok(Self {
            device: device.ok_or(E_FAIL)?,
            context: context.ok_or(E_FAIL)?,
            stage: None,
        })
    }

    fn read(
        &mut self,
        src: &ID3D11Texture2D,
        area: RECT,
        dst: &mut Vec<Pixel>,
        opaque: bool,
    ) -> Result<()> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut desc);
            if area.left < 0
                || area.top < 0
                || width(area) <= 0
                || height(area) <= 0
                || area.right as u32 > desc.Width
                || area.bottom as u32 > desc.Height
                || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            {
                return Err(E_FAIL.into());
            }
            let (w, h) = (width(area) as u32, height(area) as u32);
            if self
                .stage
                .as_ref()
                .is_none_or(|(x, y, _)| (*x, *y) != (w, h))
            {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                };
                let mut stage = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut stage))?;
                self.stage = Some((w, h, stage.ok_or(E_FAIL)?));
            }
            let stage = &self.stage.as_ref().unwrap().2;
            let region = D3D11_BOX {
                left: area.left as u32,
                top: area.top as u32,
                right: area.right as u32,
                bottom: area.bottom as u32,
                front: 0,
                back: 1,
            };
            self.context
                .CopySubresourceRegion(stage, 0, 0, 0, 0, src, 0, Some(&region));
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(stage, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let stride = map.RowPitch as usize;
            let len = stride * (h as usize - 1) + w as usize * 4;
            // Map 保证每行至少含 w 个 BGRA 像素。借用在 Unmap 前结束。
            let bytes = std::slice::from_raw_parts(map.pData.cast::<u8>(), len);
            downsample(bytes, stride, w as usize, h as usize, dst, opaque);
            self.context.Unmap(stage, 0);
        }
        Ok(())
    }
}

struct Desktop {
    dup: IDXGIOutputDuplication,
    gpu: Gpu,
    bounds: RECT,
    first: bool,
    has_frame: bool,
}

impl Desktop {
    fn new(area: RECT) -> Result<Self> {
        // 枚举所有 DXGI 适配器与输出，支持混合双显卡外接显示器直连采集。
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for a in 0..16 {
                let Ok(adapter) = factory.EnumAdapters1(a) else {
                    break;
                };
                for i in 0..16 {
                    let Ok(output) = adapter.EnumOutputs(i) else {
                        break;
                    };
                    let Ok(desc) = output.GetDesc() else {
                        continue;
                    };
                    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                        || intersect(area, desc.DesktopCoordinates) != Some(area)
                    {
                        continue;
                    }
                    let base: IDXGIAdapter = adapter.cast()?;
                    let gpu = Gpu::on_adapter(Some(&base))?;
                    let dup = output
                        .cast::<IDXGIOutput1>()?
                        .DuplicateOutput(&gpu.device)?;
                    return Ok(Self {
                        gpu,
                        dup,
                        bounds: desc.DesktopCoordinates,
                        first: true,
                        has_frame: false,
                    });
                }
            }
        }
        Err(E_FAIL.into())
    }

    fn dirty(&self, area: RECT, info: &DXGI_OUTDUPL_FRAME_INFO) -> bool {
        // 必须在 self.first 之前拦截 LastPresentTime == 0（仅光标更新、桌面纹理未初始化全黑）。
        if info.LastPresentTime == 0 {
            return false;
        }
        if self.first {
            return true;
        }
        if info.TotalMetadataBufferSize == 0 {
            return true;
        }
        let mut n = 0;
        let mut dirty = [RECT::default(); 128];
        let mut moved = [DXGI_OUTDUPL_MOVE_RECT::default(); 64];
        unsafe {
            if self
                .dup
                .GetFrameDirtyRects(size_of_val(&dirty) as u32, dirty.as_mut_ptr(), &mut n)
                .is_err()
                || dirty
                    .iter()
                    .take(n as usize / size_of::<RECT>())
                    .any(|&r| intersect(area, r).is_some())
            {
                return true;
            }
            if self
                .dup
                .GetFrameMoveRects(size_of_val(&moved) as u32, moved.as_mut_ptr(), &mut n)
                .is_err()
            {
                return true;
            }
        }
        moved
            .iter()
            .take(n as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>())
            .any(|m| {
                let b = m.DestinationRect;
                let (x, y) = (m.SourcePoint.x, m.SourcePoint.y);
                let src = RECT {
                    left: x,
                    top: y,
                    right: x + width(b),
                    bottom: y + height(b),
                };
                intersect(area, b).is_some() || intersect(area, src).is_some()
            })
    }

    fn capture(&mut self, spec: Spec, dst: &mut Vec<Pixel>) -> Result<()> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let timeout_ms = if self.first { 16 } else { 0 };
            if let Err(e) = self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut resource) {
                return if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    Ok(())
                } else {
                    Err(e)
                };
            }
            let rect = local(spec.area, self.bounds);
            let result = (|| {
                if self.dirty(rect, &info) {
                    let tex = resource.ok_or(E_FAIL)?.cast::<ID3D11Texture2D>()?;
                    self.gpu.read(&tex, rect, dst, true)?;
                    self.first = false;
                    self.has_frame = true;
                }
                Ok(())
            })();
            self.dup.ReleaseFrame()?;
            result
        }
    }
}

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const MAX_AREA: i64 = 18_000_000;

struct Feed {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    size: SizeInt32,
    region: RECT,
    last_rect: Option<RECT>,
    pixels: Vec<Pixel>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Feed {
    fn new(hwnd: HWND, device: &IDirect3DDevice) -> Result<Self> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd) }?;
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 || size.Width as i64 * size.Height as i64 > MAX_AREA
        {
            return Err(E_FAIL.into());
        }
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(device, FORMAT, 2, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture()?;
        Ok(Self {
            session,
            pool,
            size,
            region: RECT::default(),
            last_rect: None,
            pixels: Vec::new(),
        })
    }

    fn read(&mut self, gpu: &mut Gpu, spec: Spec, window: Window) -> Result<()> {
        let cur_rect = if width(window.bounds) == self.size.Width
            && height(window.bounds) == self.size.Height
        {
            window.bounds
        } else {
            window.frame
        };
        let Ok(frame) = self.pool.TryGetNextFrame() else {
            // 静止窗口被拖动平移且无新 WGC 帧时，同步平移缓存区域避免鬼影滞留旧坐标。
            if let Some(prev) = self.last_rect
                && prev != cur_rect
            {
                let dx = cur_rect.left - prev.left;
                let dy = cur_rect.top - prev.top;
                self.region = RECT {
                    left: self.region.left + dx,
                    top: self.region.top + dy,
                    right: self.region.right + dx,
                    bottom: self.region.bottom + dy,
                };
                self.last_rect = Some(cur_rect);
            }
            return Ok(());
        };
        let result = (|| {
            let size = frame.ContentSize()?;
            if size != self.size {
                return Err(E_FAIL.into());
            }
            let rect = if width(window.bounds) == size.Width && height(window.bounds) == size.Height
            {
                window.bounds
            } else {
                window.frame
            };
            let Some(area) = intersect(spec.area, rect) else {
                self.pixels.clear();
                self.last_rect = Some(rect);
                return Ok(());
            };
            let tex = unsafe {
                frame
                    .Surface()?
                    .cast::<IDirect3DDxgiInterfaceAccess>()?
                    .GetInterface::<ID3D11Texture2D>()?
            };
            gpu.read(&tex, local(area, rect), &mut self.pixels, false)?;
            self.region = local(area, spec.area);
            self.last_rect = Some(rect);
            Ok(())
        })();
        let _ = frame.Close();
        result
    }

    fn blend(&self, spec: Spec, dst: &mut [Pixel]) {
        let r = self.region;
        if self.pixels.is_empty() || width(r) <= 0 || height(r) <= 0 {
            return;
        }
        let dst_w = spec.width() as isize;
        let dst_h = spec.height() as isize;
        let src_w = (width(r) as usize).div_ceil(2);
        let x0 = r.left.div_euclid(2) as isize;
        let y0 = r.top.div_euclid(2) as isize;
        for (row, src) in self.pixels.chunks(src_w).enumerate() {
            let dy = y0 + row as isize;
            if dy < 0 || dy >= dst_h {
                continue;
            }
            let dst_row = dy as usize * dst_w as usize;
            for (col, &p) in src.iter().enumerate() {
                let dx = x0 + col as isize;
                if dx < 0 || dx >= dst_w {
                    continue;
                }
                let q = &mut dst[dst_row + dx as usize];
                if p[3] == 255 {
                    *q = p
                } else if p[3] > 0 {
                    for k in 0..3 {
                        q[k] = p[k].saturating_add(((255 - p[3]) as u16 * q[k] as u16 / 255) as u8)
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Window {
    hwnd: HWND,
    bounds: RECT,
    frame: RECT,
}

fn windows_below(spec: Spec) -> Vec<Window> {
    let mut layers = Vec::new();
    let mut current = HWND(spec.hwnd as *mut _);
    let mut budget = MAX_AREA;
    unsafe {
        for _ in 0..256 {
            let Ok(hwnd) = GetWindow(current, GW_HWNDNEXT) else {
                break;
            };
            current = hwnd;
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                continue;
            }
            let mut bounds = RECT::default();
            if GetWindowRect(hwnd, &mut bounds).is_err() || intersect(spec.area, bounds).is_none() {
                continue;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == std::process::id() {
                continue;
            }
            let mut affinity = 0;
            if GetWindowDisplayAffinity(hwnd, &mut affinity).is_ok() && affinity != 0 {
                continue;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok()
                && cloaked != 0
            {
                continue;
            }
            let mut class = [0u16; 96];
            let count = GetClassNameW(hwnd, &mut class);
            if matches!(
                String::from_utf16_lossy(&class[..count as usize]).as_str(),
                "WorkerW" | "Progman" | "SHELLDLL_DefView"
            ) {
                continue;
            }
            let mut frame = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut frame).cast(),
                size_of::<RECT>() as u32,
            )
            .is_err()
            {
                frame = bounds;
            }
            let Some(clip) = intersect(frame, spec.area) else {
                continue;
            };
            let required = width(bounds) as i64 * height(bounds) as i64;
            if required <= 0 || required > budget {
                continue;
            }
            budget -= required;
            layers.push(Window {
                hwnd,
                bounds,
                frame,
            });
            if layers.len() == 4
                || (clip == spec.area
                    && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 == 0)
            {
                break;
            }
        }
    }
    layers
}

struct Layer {
    window: Window,
    feed: Option<Feed>,
    since: Instant,
    retry: Instant,
}

#[derive(Default)]
struct Layers {
    active: Vec<Layer>,
    gpu: Option<(Gpu, IDirect3DDevice)>,
    scanned: Option<Instant>,
    retry: Option<Instant>,
}

impl Layers {
    fn compose(&mut self, spec: Spec, pixels: &mut [Pixel]) -> bool {
        let now = Instant::now();
        if self
            .scanned
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(120))
        {
            self.scanned = Some(now);
            let mut old = std::mem::take(&mut self.active);
            for window in windows_below(spec) {
                // 仅按 HWND 复用 WGC 会话，窗口拖动平移时不反复销毁重建显存池。
                let item = if let Some(i) = old.iter().position(|layer| layer.window.hwnd == window.hwnd) {
                    let mut existing = old.swap_remove(i);
                    existing.window = window;
                    existing
                } else {
                    Layer {
                        window,
                        feed: None,
                        since: now,
                        retry: now,
                    }
                };
                self.active.push(item);
            }
        }
        if self.active.is_empty() {
            self.gpu = None;
            return false;
        }
        if self.gpu.is_none() {
            if self.retry.is_some_and(|t| now < t) {
                return false;
            }
            self.gpu = Gpu::new()
                .and_then(|gpu| {
                    let device = unsafe {
                        CreateDirect3D11DeviceFromDXGIDevice(&gpu.device.cast::<IDXGIDevice>()?)?
                            .cast::<IDirect3DDevice>()?
                    };
                    Ok((gpu, device))
                })
                .ok();
            self.retry = Some(now + Duration::from_secs(5));
        }
        let Some((gpu, device)) = &mut self.gpu else {
            return false;
        };
        let mut waiting = false;
        for layer in self.active.iter_mut().rev() {
            if layer.feed.is_none() && now >= layer.retry {
                layer.feed = Feed::new(layer.window.hwnd, device).ok();
                layer.retry = now + Duration::from_secs(3);
                layer.since = now;
            }
            let Some(feed) = &mut layer.feed else {
                continue;
            };
            if feed.read(gpu, spec, layer.window).is_err() {
                layer.feed = None;
                layer.retry = now + Duration::from_millis(200);
                continue;
            }
            if feed.pixels.is_empty()
                && now.duration_since(layer.since) < Duration::from_millis(400)
            {
                waiting = true
            } else {
                feed.blend(spec, pixels)
            }
        }
        waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_images_use_mapped_row_pitch() {
        let mut raw = [0u8; 32 * 3];
        for (i, byte) in raw.iter_mut().enumerate() {
            *byte = i as u8
        }
        let mut dst = Vec::new();
        downsample(&raw, 32, 3, 3, &mut dst, true);
        assert_eq!(
            dst,
            vec![
                [18, 19, 20, 255],
                [24, 25, 26, 255],
                [66, 67, 68, 255],
                [72, 73, 74, 255]
            ]
        );
    }
    #[test]
    fn virtual_screen_crop_handles_negative_origins() {
        let a = RECT {
            left: -1920,
            top: -60,
            right: 0,
            bottom: 1020,
        };
        let b = RECT {
            left: -400,
            top: 0,
            right: 200,
            bottom: 40,
        };
        let clip = intersect(a, b).unwrap();
        assert_eq!(
            local(clip, a),
            RECT {
                left: 1520,
                top: 60,
                right: 1920,
                bottom: 100
            }
        );
    }
    #[test]
    fn detects_mostly_black_capture_including_rounded_corner_leaks() {
        assert!(is_mostly_black(&[], 0, 0));
        assert!(is_mostly_black(&[[0, 0, 0, 255]; 100], 10, 10));
        // 模拟面板四角非黑但中心被 WDA_EXCLUDEFROMCAPTURE 染黑的场景，必须拦截！
        let mut center_black = vec![[0, 0, 0, 255]; 20 * 20];
        center_black[0] = [255, 255, 255, 255];
        center_black[19] = [255, 255, 255, 255];
        center_black[19 * 20] = [255, 255, 255, 255];
        center_black[19 * 20 + 19] = [255, 255, 255, 255];
        assert!(is_mostly_black(&center_black, 20, 20));
        // 暗色但非纯黑壁纸绝不误拦
        assert!(!is_mostly_black(&[[1, 0, 0, 255]; 100], 10, 10));
    }
}
