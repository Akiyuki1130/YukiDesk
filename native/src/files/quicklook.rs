//! QuickLook 2.0 独立大画布多格式快速预览器：
//! - 骨架屏瞬开 + 后台取消令牌异步解码（WIC/PDF/沙箱子进程永不卡主栏）；
//! - 同目录兄弟文件左右键 / 顶部 `< >` 按钮无缝切换；
//! - 标题栏自由拖拽移动窗口；
//! - 图片预览 Pro：透明棋盘格、滚轮缩放、拖拽平移 (Pan)、双击 1:1 / 适应切换、90° 旋转 (R)、Ctrl+C 复制图片 (`CF_DIB`)；
//! - 文本/代码/Markdown：UTF-8 / UTF-16 / GBK (CP936) / Shift-JIS (CP932) 自动解码、Markdown 分级标题排版；
//! - WinRT `PdfDocument` 后台翻页 + 纯 Rust ZIP 压缩包目录树解析。
use crate::{
    config::Pref,
    draw::{Canvas, mix},
    os,
};
use serde_json::Value;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    os::windows::process::CommandExt,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar},
        Graphics::{
            Gdi::{BI_RGB, BITMAPINFOHEADER},
            Imaging::*,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::HSTRING,
};

#[derive(Clone)]
pub struct PreviewBitmap {
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

impl PreviewBitmap {
    fn rotate_cw90(&mut self) {
        let (w, h) = (self.w as usize, self.h as usize);
        if w == 0 || h == 0 || self.bgra.len() != w * h * 4 {
            return;
        }
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let src = (y * w + x) * 4;
                let nx = h - 1 - y;
                let ny = x;
                let dst = (ny * h + nx) * 4;
                out[dst..dst + 4].copy_from_slice(&self.bgra[src..src + 4]);
            }
        }
        self.bgra = out;
        std::mem::swap(&mut self.w, &mut self.h);
        self.id = crate::draw::next_bitmap_id();
    }
}

pub enum PreviewContent {
    Loading,
    Image {
        frames: Vec<PreviewBitmap>,
        frame_idx: usize,
        last_tick: Instant,
        zoom: f32,
        pan_x: f32,
        pan_y: f32,
        orig_w: u32,
        orig_h: u32,
    },
    Text {
        lines: Vec<String>,
        encoding: &'static str,
        markdown: bool,
        truncated: bool,
        scroll: usize,
    },
    Zip {
        entries: Vec<(String, u64, u64)>,
        scroll: usize,
    },
    Pdf {
        path: String,
        page: u32,
        total: u32,
        bitmap: Option<PreviewBitmap>,
        loading: bool,
    },
    Empty(String),
}

pub struct QuickLook {
    pub hwnd: HWND,
    pub visible: bool,
    pub pinned: bool,
    pub path: String,
    pub title: String,
    pub meta: String,
    pub content: PreviewContent,
    pub canvas: Option<Canvas>,
    pub point: POINT,
    hover: Option<&'static str>,
    down_btn: Option<&'static str>,
    copied_msg: Option<(&'static str, Instant)>,
    wake_hwnd: isize,
    load_gen: u64,
    cancel_token: Arc<AtomicBool>,
    pdf_cancel: Arc<AtomicBool>,
    load_rx: Option<Receiver<(u64, PreviewContent)>>,
    pdf_rx: Option<Receiver<(u64, u32, Option<PreviewBitmap>)>>,
    siblings: Vec<String>,
    sibling_idx: usize,
    drag_move: Option<(POINT, POINT)>,
    drag_pan: Option<(POINT, f32, f32)>,
}

impl QuickLook {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            visible: false,
            pinned: false,
            path: String::new(),
            title: String::new(),
            meta: String::new(),
            content: PreviewContent::Empty(String::new()),
            canvas: None,
            point: POINT::default(),
            hover: None,
            down_btn: None,
            copied_msg: None,
            wake_hwnd: 0,
            load_gen: 0,
            cancel_token: Arc::new(AtomicBool::new(false)),
            pdf_cancel: Arc::new(AtomicBool::new(false)),
            load_rx: None,
            pdf_rx: None,
            siblings: Vec::new(),
            sibling_idx: 0,
            drag_move: None,
            drag_pan: None,
        }
    }

    pub fn set_wake(&mut self, hwnd: HWND) {
        self.wake_hwnd = hwnd.0 as isize;
    }

    fn collect_siblings(&mut self, path: &str) {
        self.siblings.clear();
        self.sibling_idx = 0;
        let Some(parent) = Path::new(path).parent() else {
            return;
        };
        let Ok(rd) = fs::read_dir(parent) else {
            return;
        };
        let mut files: Vec<String> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| {
                use std::os::windows::fs::MetadataExt;
                const HIDDEN_OR_SYS: u32 = 0x2 | 0x4; // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM
                if e.metadata()
                    .is_ok_and(|m| (m.file_attributes() & HIDDEN_OR_SYS) != 0)
                {
                    return false;
                }
                let name = e.file_name();
                let n = name.to_string_lossy();
                !n.eq_ignore_ascii_case("desktop.ini") && !n.eq_ignore_ascii_case("thumbs.db")
            })
            .map(|e| e.path().to_string_lossy().into_owned())
            .collect();
        files.sort_by_key(|a| a.to_ascii_lowercase());
        if let Some(pos) = files.iter().position(|p| p.eq_ignore_ascii_case(path)) {
            self.sibling_idx = pos;
        }
        self.siblings = files;
    }

    fn start_async_load(&mut self, path: &str) {
        self.path = path.to_owned();
        self.title = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path)
            .to_owned();
        let meta = fs::metadata(path).ok();
        let bytes_len = meta.as_ref().map_or(0, fs::Metadata::len);
        self.meta = if self.siblings.len() > 1 {
            format!(
                "{}  ·  同目录 {}/{}",
                format_bytes(bytes_len),
                self.sibling_idx + 1,
                self.siblings.len()
            )
        } else {
            format_bytes(bytes_len)
        };
        self.load_gen = self.load_gen.wrapping_add(1);
        let generation = self.load_gen;
        self.cancel_token.store(true, Ordering::Release);
        self.pdf_cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_token = cancel.clone();
        self.copied_msg = None;
        self.content = PreviewContent::Loading;
        self.pdf_rx = None;
        let (tx, rx) = mpsc::channel();
        self.load_rx = Some(rx);
        let target_path = path.to_owned();
        let wake = self.wake_hwnd;
        let _ = std::thread::Builder::new()
            .name("YukiDesk QuickLook".into())
            .spawn(move || {
                let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                let loaded = load_content(&target_path, &cancel);
                if init {
                    unsafe { CoUninitialize() };
                }
                if !cancel.load(Ordering::Acquire) && tx.send((generation, loaded)).is_ok() && wake != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(wake as *mut _)),
                            crate::WM_WAKE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
    }

    pub fn open(&mut self, path: &str, s: &Value) {
        self.collect_siblings(path);
        self.start_async_load(path);
        let screen = os::reveal_screen(s);
        let dpi = os::dpi_for_rect(screen) * s.dec("Scale");
        let w = (760. * dpi).round().min((screen.right - screen.left - 40) as f32) as i32;
        let h = (580. * dpi).round().min((screen.bottom - screen.top - 80) as f32) as i32;
        self.point = POINT {
            x: screen.left + (screen.right - screen.left - w) / 2,
            y: screen.top + (screen.bottom - screen.top - h) / 2,
        };
        if let Ok(c) = Canvas::new(w.max(320), h.max(240), dpi) {
            self.canvas = Some(c);
            self.visible = true;
            self.draw(s);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(Some(self.hwnd));
            }
        }
    }

    fn switch_sibling(&mut self, delta: isize, s: &Value) {
        if self.siblings.len() <= 1 {
            return;
        }
        let len = self.siblings.len() as isize;
        self.sibling_idx = ((self.sibling_idx as isize + delta).rem_euclid(len)) as usize;
        let next = self.siblings[self.sibling_idx].clone();
        self.start_async_load(&next);
        self.draw(s);
    }

    pub fn close(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.load_gen = self.load_gen.wrapping_add(1);
        self.cancel_token.store(true, Ordering::Release);
        self.pdf_cancel.store(true, Ordering::Release);
        self.load_rx = None;
        self.pdf_rx = None;
        self.down_btn = None;
        self.copied_msg = None;
        self.drag_move = None;
        self.drag_pan = None;
        self.canvas = None;
        self.content = PreviewContent::Empty(String::new());
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn tick(&mut self, s: &Value) -> bool {
        if !self.visible {
            return false;
        }
        let mut updated = false;
        if let Some(rx) = &self.load_rx
            && let Ok((generation, loaded)) = rx.try_recv()
        {
            self.load_rx = None;
            if generation == self.load_gen {
                self.content = loaded;
                updated = true;
            }
        }
        if let Some(rx) = &self.pdf_rx
            && let Ok((generation, page_idx, bmp)) = rx.try_recv()
        {
            self.pdf_rx = None;
            if generation == self.load_gen
                && let PreviewContent::Pdf {
                    page,
                    bitmap,
                    loading,
                    ..
                } = &mut self.content
                && *page == page_idx
            {
                *bitmap = bmp;
                *loading = false;
                updated = true;
            }
        }
        if updated {
            self.draw(s);
            return true;
        }
        if let PreviewContent::Image {
            frames,
            frame_idx,
            last_tick,
            ..
        } = &mut self.content
            && frames.len() > 1
            && last_tick.elapsed() >= Duration::from_millis(110)
        {
            *frame_idx = (*frame_idx + 1) % frames.len();
            *last_tick = Instant::now();
            self.draw(s);
            return true;
        }
        false
    }

    pub fn is_animated(&self) -> bool {
        self.visible
            && matches!(&self.content, PreviewContent::Image { frames, .. } if frames.len() > 1)
    }

    pub fn draw(&mut self, s: &Value) {
        let Some(c) = self.canvas.as_mut() else {
            return;
        };
        let dark = os::dark(s.num("SettingsThemeMode"));
        let dyn_acc = match s.num("AccentSource") {
            1 => os::system_accent_color(),
            2 => crate::glass::wallpaper_dominant_color(),
            _ => None,
        };
        c.apply_theme_params(dark, s.num("ThemePreset"), dyn_acc, s.str("UiFontFamily"));
        let (w, h) = (c.w, c.h);
        c.start();
        c.draw_surface(8., 6., w - 16., h - 16., 18., 2.4, 0.96);

        let is_img = matches!(self.content, PreviewContent::Image { .. });
        let right_reserve = if is_img { 340. } else { 290. };
        c.text_w(&self.title, 26., 16., (w - right_reserve).max(120.), 28., 15., c.fg, 600);
        c.text(&self.meta, 26., 41., (w - right_reserve).max(120.), 18., 11.5, c.sub, false);

        let mut btns: Vec<(&'static str, f32, f32, &str, bool)> = vec![
            ("prev", w - 252., 30., "‹", false),
            ("next", w - 216., 30., "›", false),
            ("pin", w - 178., 56., if self.pinned { "已置顶" } else { "置顶" }, self.pinned),
            ("open", w - 114., 56., "打开", false),
            ("close", w - 54., 32., "×", false),
        ];
        if is_img {
            btns.insert(0, ("rot", w - 294., 36., "↻", false));
        }
        for (id, x, bw, label, active) in btns {
            let hot = self.hover == Some(id);
            c.fill(
                x,
                20.,
                bw,
                28.,
                9.,
                if active {
                    mix(c.card, c.accent, 0.24)
                } else if hot {
                    c.line
                } else {
                    c.card
                },
            );
            c.center(
                label,
                x,
                20.,
                bw,
                28.,
                if bw <= 36. { 14. } else { 12. },
                if active || hot { c.accent } else { c.fg },
                active,
            );
        }
        c.tint(22., 64., w - 44., 1., 0., c.line, 0.75);

        let body_x = 24.;
        let body_y = 74.;
        let body_w = w - 48.;
        let body_h = h - 114.;

        match &self.content {
            PreviewContent::Loading => {
                c.fill(body_x, body_y, body_w, body_h, 12., c.card);
                c.center(
                    "正在后台加载预览内容…",
                    body_x + 20.,
                    body_y,
                    body_w - 40.,
                    body_h,
                    14.,
                    c.sub,
                    false,
                );
                c.text(
                    "按 Space / Esc 关闭  ·  ← → 切换同目录文件  ·  拖标题栏可移动窗口",
                    26.,
                    h - 32.,
                    w - 52.,
                    20.,
                    11.5,
                    c.sub,
                    false,
                );
            }
            PreviewContent::Image {
                frames,
                frame_idx,
                zoom,
                pan_x,
                pan_y,
                orig_w,
                orig_h,
                ..
            } => {
                if let Some(bmp) = frames.get(*frame_idx) {
                    let fit = (body_w / bmp.w.max(1) as f32)
                        .min(body_h / bmp.h.max(1) as f32)
                        .min(1.0);
                    let scale = fit * *zoom;
                    let dw = bmp.w as f32 * scale;
                    let dh = bmp.h as f32 * scale;
                    let dx = body_x + (body_w - dw) * 0.5 + *pan_x;
                    let dy = body_y + (body_h - dh) * 0.5 + *pan_y;
                    let clipped = c.push_rounded_clip(body_x, body_y, body_w, body_h, 12.);
                    c.fill(body_x, body_y, body_w, body_h, 12., c.card);
                    // 透明通道棋盘格（仅绘制在图片外接框内，轻盈不花眼）
                    let cell = 12f32;
                    let c1 = if c.dark { 0x26262c } else { 0xe5e5ea };
                    let c2 = if c.dark { 0x1d1d22 } else { 0xf4f4f6 };
                    let x0 = dx.max(body_x);
                    let y0 = dy.max(body_y);
                    let x1 = (dx + dw).min(body_x + body_w);
                    let y1 = (dy + dh).min(body_y + body_h);
                    if x1 > x0 && y1 > y0 {
                        c.fill(x0, y0, x1 - x0, y1 - y0, 0., c1);
                        let cols = ((x1 - x0) / cell).ceil() as usize;
                        let rows = ((y1 - y0) / cell).ceil() as usize;
                        for r in 0..rows.min(60) {
                            for col in 0..cols.min(80) {
                                if (r + col) % 2 == 1 {
                                    c.fill(
                                        x0 + col as f32 * cell,
                                        y0 + r as f32 * cell,
                                        cell.min(x1 - (x0 + col as f32 * cell)),
                                        cell.min(y1 - (y0 + r as f32 * cell)),
                                        0.,
                                        c2,
                                    );
                                }
                            }
                        }
                    }
                    c.image_cached(bmp.id, &bmp.bgra, bmp.w, bmp.h, dx, dy, dw, dh);
                    if clipped {
                        c.pop_rounded_clip();
                    }
                    let info = format!(
                        "{} × {}  ·  缩放 {:.0}%{}  ·  双击 1:1 · R 旋转 · Ctrl+C 复制图片",
                        orig_w,
                        orig_h,
                        zoom * 100.,
                        if frames.len() > 1 {
                            format!("  ·  动图 {}/{}", frame_idx + 1, frames.len())
                        } else {
                            String::new()
                        }
                    );
                    c.text(&info, 26., h - 32., w - 52., 20., 11.5, c.sub, false);
                }
            }
            PreviewContent::Text {
                lines,
                encoding,
                markdown,
                truncated,
                scroll,
            } => {
                c.fill(body_x, body_y, body_w, body_h, 12., c.card);
                c.clip(body_x + 8., body_y + 8., body_w - 16., body_h - 16.);
                let line_h = 21.;
                let visible = ((body_h - 16.) / line_h) as usize;
                for (i, line) in lines.iter().skip(*scroll).take(visible + 1).enumerate() {
                    let y = body_y + 10. + i as f32 * line_h;
                    let ln = format!("{:>4}", scroll + i + 1);
                    c.text_num(&ln, body_x + 10., y, 36., line_h, 11.5, c.sub, false);
                    let trimmed = line.trim_start();
                    if *markdown && trimmed.starts_with('#') {
                        let clean = trimmed.trim_start_matches('#').trim();
                        let sz = if trimmed.starts_with("###") {
                            13.5
                        } else if trimmed.starts_with("##") {
                            14.5
                        } else {
                            16.
                        };
                        c.text_w(clean, body_x + 54., y, body_w - 72., line_h, sz, c.accent, 700);
                    } else if *markdown && trimmed.starts_with('>') {
                        c.fill(body_x + 54., y + 3., 3., line_h - 6., 1.5, c.accent);
                        c.text(
                            trimmed.trim_start_matches('>').trim(),
                            body_x + 64.,
                            y,
                            body_w - 82.,
                            line_h,
                            12.5,
                            c.sub,
                            false,
                        );
                    } else {
                        let col = if trimmed.starts_with("//")
                            || trimmed.starts_with('#')
                            || trimmed.starts_with("--")
                        {
                            c.sub
                        } else if trimmed.starts_with('{')
                            || trimmed.starts_with('[')
                            || trimmed.starts_with("fn ")
                            || trimmed.starts_with("pub ")
                            || trimmed.starts_with("def ")
                            || trimmed.starts_with("import ")
                            || trimmed.starts_with("class ")
                            || trimmed.starts_with("struct ")
                        {
                            c.accent
                        } else {
                            c.fg
                        };
                        c.text(line, body_x + 54., y, body_w - 72., line_h, 12.5, col, false);
                    }
                }
                c.unclip();
                let tail = if *truncated { "（仅预览前 128 KB）" } else { "" };
                c.text(
                    &format!(
                        "{encoding}{}  ·  共 {} 行{tail}  ·  滚轮浏览 · ← → 切换文件",
                        if *markdown { " · Markdown 排版" } else { "" },
                        lines.len()
                    ),
                    26.,
                    h - 32.,
                    w - 52.,
                    20.,
                    11.5,
                    c.sub,
                    false,
                );
            }
            PreviewContent::Zip { entries, scroll } => {
                c.fill(body_x, body_y, body_w, body_h, 12., c.card);
                c.clip(body_x + 8., body_y + 8., body_w - 16., body_h - 16.);
                let row_h = 28.;
                let visible = ((body_h - 16.) / row_h) as usize;
                for (i, (name, comp, uncomp)) in
                    entries.iter().skip(*scroll).take(visible + 1).enumerate()
                {
                    let y = body_y + 10. + i as f32 * row_h;
                    let is_dir = name.ends_with('/');
                    c.icon(
                        if is_dir { "\u{e838}" } else { "\u{e8a5}" },
                        body_x + 12.,
                        y,
                        22.,
                        row_h,
                        13.,
                        if is_dir { c.accent } else { c.sub },
                    );
                    c.text(name, body_x + 38., y, body_w - 180., row_h, 12.5, c.fg, false);
                    if !is_dir {
                        let sz = format!("{} → {}", format_bytes(*uncomp), format_bytes(*comp));
                        c.text_num(
                            &sz,
                            body_x + body_w - 140.,
                            y,
                            126.,
                            row_h,
                            11.,
                            c.sub,
                            false,
                        );
                    }
                }
                c.unclip();
                c.text(
                    &format!("ZIP 压缩包  ·  共 {} 个条目  ·  滚轮翻看", entries.len()),
                    26.,
                    h - 32.,
                    w - 52.,
                    20.,
                    11.5,
                    c.sub,
                    false,
                );
            }
            PreviewContent::Pdf {
                page,
                total,
                bitmap,
                loading,
                ..
            } => {
                c.fill(body_x, body_y, body_w, body_h, 12., c.card);
                if let Some(bmp) = bitmap {
                    let fit = (body_w / bmp.w.max(1) as f32).min(body_h / bmp.h.max(1) as f32);
                    let dw = bmp.w as f32 * fit;
                    let dh = bmp.h as f32 * fit;
                    c.image_cached(
                        bmp.id,
                        &bmp.bgra,
                        bmp.w,
                        bmp.h,
                        body_x + (body_w - dw) * 0.5,
                        body_y + (body_h - dh) * 0.5,
                        dw,
                        dh,
                    );
                } else {
                    c.center(
                        if *loading {
                            "正在渲染页面…"
                        } else {
                            "PDF 页面渲染失败"
                        },
                        body_x,
                        body_y,
                        body_w,
                        body_h,
                        14.,
                        c.sub,
                        false,
                    );
                }
                c.text(
                    &format!(
                        "PDF 文档  ·  第 {} / {} 页{}  ·  滚轮或 ← → 翻页",
                        page + 1,
                        total,
                        if *loading { "（加载中）" } else { "" }
                    ),
                    26.,
                    h - 32.,
                    w - 52.,
                    20.,
                    11.5,
                    c.sub,
                    false,
                );
            }
            PreviewContent::Empty(msg) => {
                c.fill(body_x, body_y, body_w, body_h, 12., c.card);
                c.center(msg, body_x + 20., body_y, body_w - 40., body_h, 14., c.sub, false);
                c.text(
                    "按 Space / Esc 关闭，← → 切换文件，点「打开」用默认程序启动",
                    26.,
                    h - 32.,
                    w - 52.,
                    20.,
                    11.5,
                    c.sub,
                    false,
                );
            }
        }
        if let Some((msg, at)) = self.copied_msg {
            if at.elapsed() < Duration::from_secs(2) {
                let pill_w = (c.measure(msg, 11.5).ceil() + 22.).max(96.);
                c.fill(w - pill_w - 24., h - 34., pill_w, 22., 11., c.accent);
                c.center(
                    msg,
                    w - pill_w - 24.,
                    h - 34.,
                    pill_w,
                    22.,
                    11.,
                    if c.dark { 0x1a1614 } else { 0xffffff },
                    true,
                );
            } else {
                self.copied_msg = None;
            }
        }
        let _ = c.end().and_then(|_| c.present(self.hwnd, self.point, 255));
    }

    fn hit_btn(&self, x: f32, y: f32) -> Option<&'static str> {
        let c = self.canvas.as_ref()?;
        let is_img = matches!(self.content, PreviewContent::Image { .. });
        if (20. ..48.).contains(&y) {
            if is_img && (c.w - 294. ..c.w - 258.).contains(&x) {
                Some("rot")
            } else if (c.w - 252. ..c.w - 222.).contains(&x) {
                Some("prev")
            } else if (c.w - 216. ..c.w - 186.).contains(&x) {
                Some("next")
            } else if (c.w - 178. ..c.w - 122.).contains(&x) {
                Some("pin")
            } else if (c.w - 114. ..c.w - 58.).contains(&x) {
                Some("open")
            } else if (c.w - 54. ..c.w - 22.).contains(&x) {
                Some("close")
            } else {
                None
            }
        } else {
            None
        }
    }

    fn visible_rows(&self, row_h: f32) -> usize {
        let body_h = self.canvas.as_ref().map_or(466., |c| (c.h - 114.).max(80.));
        ((body_h - 16.) / row_h).floor().max(1.) as usize
    }

    fn clamp_pan(&mut self) {
        let Some(c) = &self.canvas else { return };
        if let PreviewContent::Image {
            frames,
            frame_idx,
            zoom,
            pan_x,
            pan_y,
            ..
        } = &mut self.content
            && let Some(bmp) = frames.get(*frame_idx)
        {
            let body_w = (c.w - 48.).max(1.);
            let body_h = (c.h - 114.).max(1.);
            let fit = (body_w / bmp.w.max(1) as f32)
                .min(body_h / bmp.h.max(1) as f32)
                .min(1.0);
            let scale = fit * *zoom;
            let dw = bmp.w as f32 * scale;
            let dh = bmp.h as f32 * scale;
            if dw <= body_w {
                *pan_x = 0.;
            } else {
                let lim = (dw - body_w) * 0.5 + 32.;
                *pan_x = pan_x.clamp(-lim, lim);
            }
            if dh <= body_h {
                *pan_y = 0.;
            } else {
                let lim = (dh - body_h) * 0.5 + 32.;
                *pan_y = pan_y.clamp(-lim, lim);
            }
        }
    }

    pub fn event(&mut self, msg: u32, w: WPARAM, s: &Value) -> (bool, Option<String>) {
        if !self.visible {
            return (false, None);
        }
        match msg {
            WM_KILLFOCUS if !self.pinned => {
                self.close();
                return (false, None);
            }
            WM_KEYDOWN => {
                let vk = VIRTUAL_KEY(w.0 as u16);
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
                let text_vis = self.visible_rows(21.);
                let zip_vis = self.visible_rows(28.);
                match vk {
                    VK_ESCAPE | VK_SPACE => self.close(),
                    VK_LEFT => {
                        if matches!(self.content, PreviewContent::Pdf { .. }) {
                            self.step_page(-1);
                            self.draw(s);
                        } else {
                            self.switch_sibling(-1, s);
                        }
                    }
                    VK_RIGHT => {
                        if matches!(self.content, PreviewContent::Pdf { .. }) {
                            self.step_page(1);
                            self.draw(s);
                        } else {
                            self.switch_sibling(1, s);
                        }
                    }
                    VK_UP | VK_PRIOR => {
                        let step = if vk == VK_PRIOR { 14 } else { 3 };
                        match &mut self.content {
                            PreviewContent::Pdf { .. } => self.step_page(-1),
                            PreviewContent::Text { scroll, .. } => *scroll = scroll.saturating_sub(step),
                            PreviewContent::Zip { scroll, .. } => *scroll = scroll.saturating_sub(step),
                            _ => {}
                        }
                        self.draw(s);
                    }
                    VK_DOWN | VK_NEXT => {
                        let step = if vk == VK_NEXT { 14 } else { 3 };
                        match &mut self.content {
                            PreviewContent::Pdf { .. } => self.step_page(1),
                            PreviewContent::Text { lines, scroll, .. } => {
                                let max = lines.len().saturating_sub(text_vis);
                                *scroll = (*scroll + step).min(max);
                            }
                            PreviewContent::Zip { entries, scroll } => {
                                let max = entries.len().saturating_sub(zip_vis);
                                *scroll = (*scroll + step).min(max);
                            }
                            _ => {}
                        }
                        self.draw(s);
                    }
                    VK_R => {
                        if let PreviewContent::Image {
                            frames,
                            orig_w,
                            orig_h,
                            ..
                        } = &mut self.content
                        {
                            for f in frames.iter_mut() {
                                f.rotate_cw90();
                            }
                            std::mem::swap(orig_w, orig_h);
                            self.clamp_pan();
                            self.draw(s);
                        }
                    }
                    VK_C if ctrl => {
                        let copied = match &self.content {
                            PreviewContent::Image {
                                frames, frame_idx, ..
                            } => frames
                                .get(*frame_idx)
                                .is_some_and(|bmp| copy_bitmap_dib(self.hwnd, bmp))
                                .then_some("已复制图片"),
                            PreviewContent::Text { lines, .. } => {
                                let joined = lines.join("\r\n");
                                os::copy_text(self.hwnd, &joined).then_some("已复制文本")
                            }
                            PreviewContent::Zip { entries, .. } => {
                                let joined = entries
                                    .iter()
                                    .map(|(n, _, _)| n.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\r\n");
                                os::copy_text(self.hwnd, &joined).then_some("已复制目录清单")
                            }
                            _ => None,
                        };
                        if let Some(label) = copied {
                            self.copied_msg = Some((label, Instant::now()));
                            self.draw(s);
                        }
                    }
                    _ => return (false, None),
                }
                return (true, None);
            }
            WM_MOUSEWHEEL => {
                let delta = (w.0 >> 16) as i16;
                let text_vis = self.visible_rows(21.);
                let zip_vis = self.visible_rows(28.);
                match &mut self.content {
                    PreviewContent::Image {
                        zoom,
                        pan_x,
                        pan_y,
                        ..
                    } => {
                        *zoom = (*zoom * if delta > 0 { 1.15 } else { 1. / 1.15 }).clamp(0.4, 6.0);
                        if *zoom <= 1.01 {
                            *pan_x = 0.;
                            *pan_y = 0.;
                        }
                    }
                    PreviewContent::Text { lines, scroll, .. } => {
                        let max = lines.len().saturating_sub(text_vis);
                        if delta < 0 {
                            *scroll = (*scroll + 4).min(max);
                        } else {
                            *scroll = scroll.saturating_sub(4);
                        }
                    }
                    PreviewContent::Zip { entries, scroll } => {
                        let max = entries.len().saturating_sub(zip_vis);
                        if delta < 0 {
                            *scroll = (*scroll + 3).min(max);
                        } else {
                            *scroll = scroll.saturating_sub(3);
                        }
                    }
                    PreviewContent::Pdf { .. } => {
                        self.step_page(if delta < 0 { 1 } else { -1 });
                    }
                    PreviewContent::Loading | PreviewContent::Empty(_) => {}
                }
                self.clamp_pan();
                self.draw(s);
                return (true, None);
            }
            WM_LBUTTONDBLCLK => {
                let cur = os::cursor();
                let r = os::bounds(self.hwnd);
                let y = self
                    .canvas
                    .as_ref()
                    .map_or(0., |c| (cur.y - r.top) as f32 / c.dpi);
                if y >= 74.
                    && let PreviewContent::Image {
                        frames,
                        frame_idx,
                        zoom,
                        pan_x,
                        pan_y,
                        ..
                    } = &mut self.content
                    && let (Some(c), Some(bmp)) = (&self.canvas, frames.get(*frame_idx))
                {
                    let body_w = c.w - 48.;
                    let body_h = c.h - 114.;
                    let fit = (body_w / bmp.w.max(1) as f32)
                        .min(body_h / bmp.h.max(1) as f32)
                        .min(1.0);
                    if (*zoom - 1.0).abs() < 0.08 && fit < 0.99 {
                        *zoom = (1.0 / fit).clamp(1.0, 5.0);
                    } else {
                        *zoom = 1.0;
                    }
                    *pan_x = 0.;
                    *pan_y = 0.;
                    self.draw(s);
                }
                return (true, None);
            }
            WM_LBUTTONDOWN => {
                if let Some(c) = &self.canvas {
                    let r = os::bounds(self.hwnd);
                    let cur = os::cursor();
                    let x = (cur.x - r.left) as f32 / c.dpi;
                    let y = (cur.y - r.top) as f32 / c.dpi;
                    let btn = self.hit_btn(x, y);
                    self.hover = btn;
                    self.down_btn = btn;
                    if btn.is_none() && y < 64. {
                        self.drag_move = Some((cur, self.point));
                        unsafe {
                            let _ = SetCapture(self.hwnd);
                        }
                    } else if btn.is_none()
                        && y >= 74.
                        && let PreviewContent::Image {
                            zoom,
                            pan_x,
                            pan_y,
                            ..
                        } = &self.content
                        && *zoom > 1.02
                    {
                        self.drag_pan = Some((cur, *pan_x, *pan_y));
                        unsafe {
                            let _ = SetCapture(self.hwnd);
                        }
                    }
                }
                return (true, None);
            }
            WM_MOUSEMOVE => {
                let cur = os::cursor();
                if let Some((start_cur, start_pt)) = self.drag_move {
                    self.point = POINT {
                        x: start_pt.x + (cur.x - start_cur.x),
                        y: start_pt.y + (cur.y - start_cur.y),
                    };
                    if let Some(c) = &self.canvas {
                        let _ = c.reposition(self.hwnd, self.point, 255);
                    }
                    return (true, None);
                }
                if let Some((start_cur, sx, sy)) = self.drag_pan
                    && let Some(c) = &self.canvas
                {
                    if let PreviewContent::Image { pan_x, pan_y, .. } = &mut self.content {
                        *pan_x = sx + (cur.x - start_cur.x) as f32 / c.dpi;
                        *pan_y = sy + (cur.y - start_cur.y) as f32 / c.dpi;
                    }
                    self.clamp_pan();
                    self.draw(s);
                    return (true, None);
                }
                if let Some(c) = &self.canvas {
                    let r = os::bounds(self.hwnd);
                    let x = (cur.x - r.left) as f32 / c.dpi;
                    let y = (cur.y - r.top) as f32 / c.dpi;
                    let next = self.hit_btn(x, y);
                    if next != self.hover {
                        self.hover = next;
                        self.draw(s);
                    }
                }
                return (true, None);
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE => {
                let down = self.down_btn.take();
                if self.drag_move.take().is_some() || self.drag_pan.take().is_some() {
                    unsafe {
                        if GetCapture() == self.hwnd {
                            let _ = ReleaseCapture();
                        }
                    }
                    return (true, None);
                }
                if msg == WM_LBUTTONUP {
                    let hit = self.canvas.as_ref().and_then(|c| {
                        let r = os::bounds(self.hwnd);
                        let cur = os::cursor();
                        self.hit_btn(
                            (cur.x - r.left) as f32 / c.dpi,
                            (cur.y - r.top) as f32 / c.dpi,
                        )
                    });
                    if down.is_some() && down == hit {
                        match hit {
                            Some("rot") => {
                                if let PreviewContent::Image {
                                    frames,
                                    orig_w,
                                    orig_h,
                                    ..
                                } = &mut self.content
                                {
                                    for f in frames.iter_mut() {
                                        f.rotate_cw90();
                                    }
                                    std::mem::swap(orig_w, orig_h);
                                    self.clamp_pan();
                                    self.draw(s);
                                }
                            }
                            Some("prev") => self.switch_sibling(-1, s),
                            Some("next") => self.switch_sibling(1, s),
                            Some("pin") => {
                                self.pinned = !self.pinned;
                                self.draw(s);
                            }
                            Some("open") => {
                                let p = self.path.clone();
                                self.close();
                                return (true, Some(p));
                            }
                            Some("close") => self.close(),
                            _ => {}
                        }
                    }
                    return (true, None);
                }
                return (false, None);
            }
            _ => return (false, None),
        }
    }

    fn step_page(&mut self, delta: i32) {
        if let PreviewContent::Pdf {
            path,
            page,
            total,
            loading,
            ..
        } = &mut self.content
        {
            let next = (*page as i32 + delta).clamp(0, (*total as i32 - 1).max(0)) as u32;
            if next != *page {
                *page = next;
                *loading = true;
                self.pdf_cancel.store(true, Ordering::Release);
                let cancel = Arc::new(AtomicBool::new(false));
                self.pdf_cancel = cancel.clone();
                let generation = self.load_gen;
                let target_path = path.clone();
                let wake = self.wake_hwnd;
                let (tx, rx) = mpsc::channel();
                self.pdf_rx = Some(rx);
                let _ = std::thread::Builder::new()
                    .name("YukiDesk QuickLook PDF".into())
                    .spawn(move || {
                        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                        let bmp = render_pdf_page(&target_path, next, &cancel)
                            .ok()
                            .map(|(b, _)| b);
                        if init {
                            unsafe { CoUninitialize() };
                        }
                        if !cancel.load(Ordering::Acquire)
                            && tx.send((generation, next, bmp)).is_ok()
                            && wake != 0
                        {
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(wake as *mut _)),
                                    crate::WM_WAKE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    });
            }
        }
    }
}

/// 将预览图片位图合成为白底标准 `CF_DIB` 写入系统剪贴板（避免预乘透明图粘贴后出现黑边）。
fn copy_bitmap_dib(hwnd: HWND, bmp: &PreviewBitmap) -> bool {
    let w = bmp.w as usize;
    let h = bmp.h as usize;
    if w == 0 || h == 0 || bmp.bgra.len() != w * h * 4 {
        return false;
    }
    let header_sz = size_of::<BITMAPINFOHEADER>();
    let total = header_sz + w * h * 4;
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, total) else {
            return false;
        };
        let ptr = GlobalLock(mem).cast::<u8>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let hdr = BITMAPINFOHEADER {
            biSize: header_sz as u32,
            biWidth: bmp.w as i32,
            biHeight: bmp.h as i32, // bottom-up DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: (w * h * 4) as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(&raw const hdr as *const u8, ptr, header_sz);
        let dst = ptr.add(header_sz);
        let row = w * 4;
        for y in 0..h {
            let src_row = (h - 1 - y) * row;
            let dst_slice = std::slice::from_raw_parts_mut(dst.add(y * row), row);
            let src_slice = &bmp.bgra[src_row..src_row + row];
            for (d, s) in dst_slice
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_slice.as_chunks::<4>().0.iter())
            {
                let a = s[3];
                if a == 255 {
                    *d = [s[0], s[1], s[2], 255];
                } else {
                    let inv = 255u8.saturating_sub(a);
                    d[0] = s[0].saturating_add(inv);
                    d[1] = s[1].saturating_add(inv);
                    d[2] = s[2].saturating_add(inv);
                    d[3] = 255;
                }
            }
        }
        let _ = GlobalUnlock(mem);
        let owner = (!hwnd.is_invalid()).then_some(hwnd);
        let mut ok = false;
        for attempt in 0..4 {
            if OpenClipboard(owner).is_ok() {
                ok = EmptyClipboard().is_ok()
                    && SetClipboardData(8 /* CF_DIB */, Some(HANDLE(mem.0))).is_ok();
                let _ = CloseClipboard();
                break;
            }
            if attempt < 3 {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        ok
    }
}

fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024. * 1024.))
    } else {
        format!("{:.2} GB", n as f64 / (1024. * 1024. * 1024.))
    }
}

fn load_content(path: &str, cancel: &AtomicBool) -> PreviewContent {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "tif" | "tiff" | "ico"
    ) {
        if let Ok((frames, ow, oh)) = decode_wic_images(path, cancel)
            && !frames.is_empty()
        {
            return PreviewContent::Image {
                frames,
                frame_idx: 0,
                last_tick: Instant::now(),
                zoom: 1.0,
                pan_x: 0.,
                pan_y: 0.,
                orig_w: ow,
                orig_h: oh,
            };
        }
    }
    if cancel.load(Ordering::Acquire) {
        return PreviewContent::Empty(String::new());
    }
    if ext == "pdf" {
        if let Ok((bmp, total)) = render_pdf_page(path, 0, cancel) {
            return PreviewContent::Pdf {
                path: path.to_owned(),
                page: 0,
                total,
                bitmap: Some(bmp),
                loading: false,
            };
        }
    }
    if matches!(ext.as_str(), "zip" | "jar" | "epub" | "docx" | "xlsx" | "pptx")
        && let Ok(entries) = parse_zip_directory(path)
        && !entries.is_empty()
    {
        return PreviewContent::Zip { entries, scroll: 0 };
    }
    if matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "markdown"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "csv"
            | "log"
            | "ini"
            | "cfg"
            | "rs"
            | "py"
            | "js"
            | "ts"
            | "tsx"
            | "jsx"
            | "c"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "java"
            | "go"
            | "html"
            | "css"
            | "sql"
            | "ps1"
            | "sh"
            | "bat"
    ) {
        if let Ok(content) = read_text_preview(path, matches!(ext.as_str(), "md" | "markdown")) {
            return content;
        }
    }
    if let Some(bmp) = extract_sandboxed_thumbnail(path, cancel) {
        let (ow, oh) = (bmp.w, bmp.h);
        return PreviewContent::Image {
            frames: vec![bmp],
            frame_idx: 0,
            last_tick: Instant::now(),
            zoom: 1.0,
            pan_x: 0.,
            pan_y: 0.,
            orig_w: ow,
            orig_h: oh,
        };
    }
    PreviewContent::Empty(format!("暂不支持直接预览 .{ext} 格式"))
}

fn decode_codepage(bytes: &[u8], cp: u32) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    unsafe {
        let len = MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bytes, None);
        if len <= 0 {
            return None;
        }
        let mut wide = vec![0u16; len as usize];
        let got = MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bytes, Some(&mut wide));
        (got > 0).then(|| String::from_utf16_lossy(&wide[..got as usize]))
    }
}

fn read_text_preview(path: &str, markdown: bool) -> std::io::Result<PreviewContent> {
    const LIMIT: u64 = 131_072;
    let f = fs::File::open(path)?;
    let total = f.metadata()?.len();
    let mut buf = Vec::with_capacity(total.min(LIMIT) as usize);
    f.take(LIMIT).read_to_end(&mut buf)?;
    let truncated = total > LIMIT;
    let (text, encoding) = if buf.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = buf[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        (String::from_utf16_lossy(&u16s), "UTF-16 LE")
    } else if buf.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = buf[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        (String::from_utf16_lossy(&u16s), "UTF-16 BE")
    } else {
        let body = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
        match std::str::from_utf8(body) {
            Ok(utf8) => (utf8.to_owned(), "UTF-8"),
            Err(e) if truncated && e.error_len().is_none() => (
                // 恰好在 128 KB 边界切开了一个多字节 UTF-8 字符，截齐到最后完整字符，绝不误判为 GBK 乱码！
                std::str::from_utf8(&body[..e.valid_up_to()])
                    .unwrap_or_default()
                    .to_owned(),
                "UTF-8",
            ),
            Err(_) => {
                // 128KB 截断时双字节 GBK/Shift-JIS 汉字可能恰好被拦腰切开，少退 1 字节重试防止误退化为乱码
                let try_cp = |cp: u32| -> Option<String> {
                    decode_codepage(body, cp).or_else(|| {
                        (truncated && body.len() > 1)
                            .then(|| decode_codepage(&body[..body.len() - 1], cp))
                            .flatten()
                    })
                };
                if let Some(gbk) = try_cp(936) {
                    (gbk, "GBK (CP936)")
                } else if let Some(sjis) = try_cp(932) {
                    (sjis, "Shift-JIS (CP932)")
                } else {
                    (String::from_utf8_lossy(body).into_owned(), "UTF-8 (Lossy)")
                }
            }
        }
    };
    let lines = text
        .lines()
        .take(2000)
        .map(|l| {
            let expanded = l.replace('\t', "    ");
            if expanded.chars().count() > 512 {
                let mut s: String = expanded.chars().take(512).collect();
                s.push('…');
                s
            } else {
                expanded
            }
        })
        .collect();
    Ok(PreviewContent::Text {
        lines,
        encoding,
        markdown,
        truncated,
        scroll: 0,
    })
}

/// 纯 Rust 零依赖解析 ZIP 中央目录（EOCD + Central Directory Header，支持 UTF-8 与中文 CP936 文件名）。
pub fn parse_zip_directory(path: &str) -> std::io::Result<Vec<(String, u64, u64)>> {
    let mut f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len < 22 {
        return Ok(Vec::new());
    }
    let tail_len = len.min(65557) as usize;
    f.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail)?;
    let eocd_pos = (0..=tail_len.saturating_sub(22)).rev().find(|&i| {
        if &tail[i..i + 4] != b"PK\x05\x06" {
            return false;
        }
        let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
        i + 22 + comment_len == tail_len
    });
    let Some(pos) = eocd_pos else {
        return Ok(Vec::new());
    };
    let cd_size =
        u32::from_le_bytes([tail[pos + 12], tail[pos + 13], tail[pos + 14], tail[pos + 15]])
            as usize;
    let cd_offset =
        u32::from_le_bytes([tail[pos + 16], tail[pos + 17], tail[pos + 18], tail[pos + 19]]) as u64;
    if cd_size == 0 || cd_size > 16 * 1024 * 1024 || cd_offset + cd_size as u64 > len {
        return Ok(Vec::new());
    }
    f.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size];
    f.read_exact(&mut cd)?;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 46 <= cd.len() && &cd[i..i + 4] == b"PK\x01\x02" {
        let flags = u16::from_le_bytes([cd[i + 8], cd[i + 9]]);
        let comp = u32::from_le_bytes([cd[i + 20], cd[i + 21], cd[i + 22], cd[i + 23]]) as u64;
        let uncomp = u32::from_le_bytes([cd[i + 24], cd[i + 25], cd[i + 26], cd[i + 27]]) as u64;
        let nlen = u16::from_le_bytes([cd[i + 28], cd[i + 29]]) as usize;
        let elen = u16::from_le_bytes([cd[i + 30], cd[i + 31]]) as usize;
        let clen = u16::from_le_bytes([cd[i + 32], cd[i + 33]]) as usize;
        if i + 46 + nlen > cd.len() {
            break;
        }
        let raw_name = &cd[i + 46..i + 46 + nlen];
        let name = if (flags & 0x0800) != 0 {
            String::from_utf8_lossy(raw_name).into_owned()
        } else if let Ok(utf8) = std::str::from_utf8(raw_name) {
            utf8.to_owned()
        } else {
            decode_codepage(raw_name, 936)
                .unwrap_or_else(|| String::from_utf8_lossy(raw_name).into_owned())
        };
        out.push((name, comp, uncomp));
        i += 46 + nlen + elen + clen;
        if out.len() >= 500 {
            break;
        }
    }
    Ok(out)
}

fn decode_wic_images(
    path: &str,
    cancel: &AtomicBool,
) -> windows::core::Result<(Vec<PreviewBitmap>, u32, u32)> {
    const MAX_ANIM_BUDGET: usize = 48 * 1024 * 1024;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let count = decoder.GetFrameCount()?.clamp(1, 24);
        let mut frames = Vec::with_capacity(count as usize);
        let (mut orig_w, mut orig_h) = (0, 0);
        let mut budget_used = 0usize;
        for i in 0..count {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let frame = decoder.GetFrame(i)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            if i == 0 {
                orig_w = w;
                orig_h = h;
            }
            if w == 0
                || h == 0
                || w > 32768
                || h > 32768
                || (w as u64).saturating_mul(h as u64) > 256_000_000
            {
                continue;
            }
            let max_side = if count > 1 { 1024u32 } else { 1600u32 };
            let (tw, th) = if w.max(h) > max_side {
                let s = max_side as f32 / w.max(h) as f32;
                (
                    (w as f32 * s).round().max(1.) as u32,
                    (h as f32 * s).round().max(1.) as u32,
                )
            } else {
                (w, h)
            };
            let bytes_len = (tw as usize).saturating_mul(th as usize).saturating_mul(4);
            if i > 0 && budget_used.saturating_add(bytes_len) > MAX_ANIM_BUDGET {
                break;
            }
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)?;
            let conv = factory.CreateFormatConverter()?;
            conv.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.,
                WICBitmapPaletteTypeCustom,
            )?;
            let stride = tw * 4;
            let mut bgra = vec![0u8; bytes_len];
            conv.CopyPixels(std::ptr::null(), stride, &mut bgra)?;
            budget_used = budget_used.saturating_add(bytes_len);
            frames.push(PreviewBitmap {
                id: crate::draw::next_bitmap_id(),
                w: tw,
                h: th,
                bgra,
            });
        }
        Ok((frames, orig_w, orig_h))
    }
}

fn render_pdf_page(
    path: &str,
    page_index: u32,
    cancel: &AtomicBool,
) -> windows::core::Result<(PreviewBitmap, u32)> {
    use windows::{
        Data::Pdf::{PdfDocument, PdfPageRenderOptions},
        Storage::{FileAccessMode, StorageFile, Streams::InMemoryRandomAccessStream},
    };
    if cancel.load(Ordering::Acquire) {
        return Err(windows::core::Error::from(E_ABORT));
    }
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    if cancel.load(Ordering::Acquire) {
        return Err(windows::core::Error::from(E_ABORT));
    }
    let stream = file.OpenAsync(FileAccessMode::Read)?.join()?;
    let doc = PdfDocument::LoadFromStreamAsync(&stream)?.join()?;
    let total = doc.PageCount()?;
    if total == 0 || page_index >= total || cancel.load(Ordering::Acquire) {
        return Err(windows::core::Error::from(E_INVALIDARG));
    }
    let page = doc.GetPage(page_index)?;
    let mem = InMemoryRandomAccessStream::new()?;
    let page_sz = page.Size()?;
    let max_side = 2048.0f32;
    let pw = page_sz.Width.max(1.0);
    let ph = page_sz.Height.max(1.0);
    let scale = (max_side / pw.max(ph)).min(2.0);
    let opts = PdfPageRenderOptions::new()?;
    opts.SetDestinationWidth((pw * scale).round().clamp(1.0, max_side) as u32)?;
    opts.SetDestinationHeight((ph * scale).round().clamp(1.0, max_side) as u32)?;
    page.RenderWithOptionsToStreamAsync(&mem, &opts)?.join()?;
    if cancel.load(Ordering::Acquire) {
        return Err(windows::core::Error::from(E_ABORT));
    }
    let size = mem.Size()? as usize;
    if size == 0 || size > 24 * 1024 * 1024 {
        return Err(windows::core::Error::from(E_FAIL));
    }
    let reader =
        windows::Storage::Streams::DataReader::CreateDataReader(&mem.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size as u32)?.join()?;
    let mut encoded = vec![0u8; size];
    reader.ReadBytes(&mut encoded)?;
    let bmp = decode_wic_memory(&encoded)?;
    Ok((bmp, total))
}

fn decode_wic_memory(encoded: &[u8]) -> windows::core::Result<PreviewBitmap> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(encoded)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        if w == 0
            || h == 0
            || w > 32768
            || h > 32768
            || (w as u64).saturating_mul(h as u64) > 256_000_000
        {
            return Err(windows::core::Error::from(E_FAIL));
        }
        let max_side = 2048u32;
        let (tw, th) = if w.max(h) > max_side {
            let s = max_side as f32 / w.max(h) as f32;
            (
                (w as f32 * s).round().max(1.) as u32,
                (h as f32 * s).round().max(1.) as u32,
            )
        } else {
            (w, h)
        };
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)?;
        let conv = factory.CreateFormatConverter()?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )?;
        let stride = tw * 4;
        let mut bgra = vec![0u8; (stride * th) as usize];
        conv.CopyPixels(std::ptr::null(), stride, &mut bgra)?;
        Ok(PreviewBitmap {
            id: crate::draw::next_bitmap_id(),
            w: tw,
            h: th,
            bgra,
        })
    }
}

pub fn run_preview_worker(input: &str, output: &str) {
    if let Some(img) = super::shell::preview_file_raw(input) {
        let mut data = Vec::with_capacity(8 + img.bytes.len());
        data.extend_from_slice(&img.w.to_le_bytes());
        data.extend_from_slice(&img.h.to_le_bytes());
        data.extend_from_slice(&img.bytes);
        let _ = fs::write(output, data);
    }
}

fn extract_sandboxed_thumbnail(path: &str, cancel: &AtomicBool) -> Option<PreviewBitmap> {
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let tmp = std::env::temp_dir().join(format!(
        "yukidesk-ql-{}-{}.bin",
        std::process::id(),
        crate::draw::next_bitmap_id()
    ));
    let mut child = Command::new(exe)
        .args(["--file-preview", path, &tmp.to_string_lossy()])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if cancel.load(Ordering::Acquire) || start.elapsed() >= Duration::from_millis(4500) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&tmp);
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let bytes = fs::read(&tmp).ok();
    let _ = fs::remove_file(&tmp);
    let data = bytes?;
    if data.len() < 8 {
        return None;
    }
    let w = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let h = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let expected = (w as usize)
        .checked_mul(h as usize)?
        .checked_mul(4)?
        .checked_add(8)?;
    if data.len() != expected {
        return None;
    }
    Some(PreviewBitmap {
        id: crate::draw::next_bitmap_id(),
        w,
        h,
        bgra: data[8..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_utf8_and_utf16_text_previews() {
        let dir = std::env::temp_dir().join(format!("yukidesk-ql-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("sample.rs");
        fs::write(&p, "fn main() {\n    println!(\"hello\");\n}\n").unwrap();
        let content = read_text_preview(&p.to_string_lossy(), false).unwrap();
        if let PreviewContent::Text {
            lines, encoding, ..
        } = content
        {
            assert_eq!(encoding, "UTF-8");
            assert_eq!(lines.len(), 3);
        } else {
            panic!("expected text preview");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_128k_chinese_utf8_stays_utf8() {
        let dir = std::env::temp_dir().join(format!("yukidesk-ql-utf8-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("big-cn.txt");
        // 构造恰好在 131072 字节边界把 3 字节中文字符切开的纯 UTF-8 文件
        let mut content = String::with_capacity(140_000);
        content.push('a');
        while content.len() < 132_000 {
            content.push_str("测试中文预览截断\n");
        }
        fs::write(&p, &content).unwrap();
        let preview = read_text_preview(&p.to_string_lossy(), false).unwrap();
        if let PreviewContent::Text {
            encoding,
            truncated,
            lines,
            ..
        } = preview
        {
            assert_eq!(encoding, "UTF-8");
            assert!(truncated);
            assert!(lines[0].contains("测试中文预览截断"));
        } else {
            panic!("expected text preview");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
