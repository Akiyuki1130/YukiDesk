//! 原生剪贴板历史引擎 2.0 + 可视化剪贴板面板：
//! - 监听 `AddClipboardFormatListener`，自动遵守密码管理器隐私标记；
//! - 支持文本、链接、色值、真文件列表（`CF_HDROP` 回写）与图片截图（`CF_DIB` 抓取缩略图与原图回写）；
//! - 支持本地 JSON 持久化（文本/链接/色值/文件与置顶状态）、分类筛选、置顶、删除与清空非置顶；
//! - 支持选中回写后一键模拟 `Ctrl+V` 自动粘贴到前一个活动窗口。
use crate::{
    draw::{Canvas, mix},
    os,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::Path,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, WPARAM},
        Graphics::Gdi::BITMAPINFOHEADER,
        System::{
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Threading::GetCurrentProcessId,
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
                SendInput, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LWIN, VK_MENU,
                VK_RETURN, VK_RWIN, VK_SHIFT, VK_UP, VK_V,
            },
            Shell::{DragQueryFileW, HDROP},
            WindowsAndMessaging::{
                GetForegroundWindow, GetWindowThreadProcessId, WM_CANCELMODE, WM_CAPTURECHANGED,
                WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
                WM_RBUTTONUP,
            },
        },
    },
    core::w,
};

const MAX_ITEMS: usize = 50;
const MAX_DIB_BYTES: usize = 12 * 1024 * 1024;
const MAX_IMAGES_KEPT: usize = 8;
const MAX_IMAGE_TOTAL_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Link,
    Color(u32),
    Files,
    Image,
}

#[derive(Clone, Debug)]
pub struct ClipEntry {
    pub id: u64,
    pub text: String,
    pub preview: String,
    pub kind: ClipKind,
    pub pinned: bool,
    pub dib: Option<Vec<u8>>,
    pub thumb: Option<(u64, u32, u32, Vec<u8>)>,
}

pub struct ClipboardHistory {
    hwnd: HWND,
    registered: bool,
    enabled: bool,
    next_id: u64,
    fmt_exclude: u32,
    fmt_viewer_ignore: u32,
    fmt_can_history: u32,
    entries: VecDeque<ClipEntry>,
    ignore_seq: Option<u32>,
    dirty: bool,
}

impl Default for ClipboardHistory {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            registered: false,
            enabled: true,
            next_id: 1,
            fmt_exclude: 0,
            fmt_viewer_ignore: 0,
            fmt_can_history: 0,
            entries: VecDeque::new(),
            ignore_seq: None,
            dirty: false,
        }
    }
}

impl Drop for ClipboardHistory {
    fn drop(&mut self) {
        if self.registered && !self.hwnd.is_invalid() {
            unsafe {
                let _ = RemoveClipboardFormatListener(self.hwnd);
            }
        }
    }
}

/// 将任意多个绝对路径打包为标准 `CF_HDROP`（`DROPFILES` + 双 `\0` 结尾 UTF-16）写入剪贴板。
pub fn copy_files_hdrop(hwnd: HWND, paths: &[String]) -> bool {
    let valid: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty() && Path::new(p).exists())
        .collect();
    if valid.is_empty() {
        return false;
    }
    let mut wide: Vec<u16> = Vec::new();
    for p in valid {
        wide.extend(p.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    // DROPFILES 固定头 20 字节：pFiles(u32=20), pt.x(i32=0), pt.y(i32=0), fNC(i32=0), fWide(i32=1)
    let header_len = 20usize;
    let total = header_len + wide.len() * 2;
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, total) else {
            return false;
        };
        let ptr = GlobalLock(mem).cast::<u8>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let header: [u32; 5] = [header_len as u32, 0, 0, 0, 1];
        std::ptr::copy_nonoverlapping(header.as_ptr().cast::<u8>(), ptr, header_len);
        std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), ptr.add(header_len), wide.len() * 2);
        let _ = GlobalUnlock(mem);
        let owner = (!hwnd.is_invalid()).then_some(hwnd);
        let mut ok = false;
        for attempt in 0..4 {
            if OpenClipboard(owner).is_ok() {
                ok = EmptyClipboard().is_ok()
                    && SetClipboardData(15 /* CF_HDROP */, Some(HANDLE(mem.0))).is_ok();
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

fn copy_dib_raw(hwnd: HWND, dib: &[u8]) -> bool {
    if dib.is_empty() {
        return false;
    }
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, dib.len()) else {
            return false;
        };
        let ptr = GlobalLock(mem).cast::<u8>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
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

/// 等待修饰键抬起并确认焦点归还至外部窗口（最多 250ms）后再发送 `Ctrl+V`。
pub fn simulate_ctrl_v(target_hwnd: HWND) {
    let target_raw = target_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("YukiDesk AutoPaste".into())
        .spawn(move || {
            let own_pid = unsafe { GetCurrentProcessId() };
            let deadline = std::time::Instant::now() + Duration::from_millis(250);
            let ready;
            loop {
                let mods_down = unsafe {
                    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                        .iter()
                        .any(|vk| (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0)
                };
                let fg = unsafe { GetForegroundWindow() };
                let mut fg_pid = 0u32;
                if !fg.is_invalid() {
                    unsafe {
                        GetWindowThreadProcessId(fg, Some(&mut fg_pid));
                    }
                }
                let external_fg = !fg.is_invalid() && fg_pid != 0 && fg_pid != own_pid;
                let matches_target = target_raw == 0 || fg.0 as isize == target_raw;
                if !mods_down && external_fg && matches_target {
                    ready = true;
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    // 指定了原目标窗口但超时未切回时宁可放弃自动粘贴，避免误粘贴到其他前台窗口。
                    ready = !mods_down && external_fg && target_raw == 0;
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            if !ready {
                return;
            }
            // 目标窗口刚切回前台时留出 25ms 让其输入焦点队列就绪，并二次校验焦点未漂移。
            std::thread::sleep(Duration::from_millis(25));
            if target_raw != 0 {
                let fg = unsafe { GetForegroundWindow() };
                if fg.0 as isize != target_raw {
                    return;
                }
            }
            let key = |vk: u16, up: bool| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            Default::default()
                        },
                        ..Default::default()
                    },
                },
            };
            let seq = [
                key(VK_CONTROL.0, false),
                key(VK_V.0, false),
                key(VK_V.0, true),
                key(VK_CONTROL.0, true),
            ];
            unsafe {
                let _ = SendInput(&seq, size_of::<INPUT>() as i32);
            }
        });
}

fn make_dib_thumb(dib: &[u8]) -> Option<(u32, u32, (u64, u32, u32, Vec<u8>))> {
    if dib.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let hdr = unsafe { std::ptr::read_unaligned(dib.as_ptr().cast::<BITMAPINFOHEADER>()) };
    if hdr.biWidth <= 0 || !matches!(hdr.biCompression, 0 | 3) {
        return None;
    }
    let w = hdr.biWidth as u32;
    let h = hdr.biHeight.unsigned_abs();
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return None;
    }
    let bpp = hdr.biBitCount;
    if bpp != 24 && bpp != 32 {
        return None;
    }
    let hdr_size = (hdr.biSize as usize).max(size_of::<BITMAPINFOHEADER>());
    if hdr_size > dib.len() {
        return None;
    }
    // BI_BITFIELDS (3) 时：V3 头(40B)在头后紧跟 12 字节 RGB 掩码；V4/V5 头(>=52B)掩码内嵌在 dib[40..52]
    let mut r_mask = 0x00ff_0000u32;
    let mut g_mask = 0x0000_ff00u32;
    let mut b_mask = 0x0000_00ffu32;
    let masks_bytes = if hdr.biCompression == 3 {
        if hdr_size == 40 {
            if 52 > dib.len() {
                return None;
            }
            r_mask = u32::from_le_bytes(dib[40..44].try_into().ok()?);
            g_mask = u32::from_le_bytes(dib[44..48].try_into().ok()?);
            b_mask = u32::from_le_bytes(dib[48..52].try_into().ok()?);
            12usize
        } else if hdr_size >= 52 {
            r_mask = u32::from_le_bytes(dib[40..44].try_into().ok()?);
            g_mask = u32::from_le_bytes(dib[44..48].try_into().ok()?);
            b_mask = u32::from_le_bytes(dib[48..52].try_into().ok()?);
            0usize
        } else {
            return None;
        }
    } else {
        0usize
    };
    let palette_bytes = (hdr.biClrUsed as usize).checked_mul(4)?;
    let pixel_off = hdr_size
        .checked_add(masks_bytes)?
        .checked_add(palette_bytes)?;
    let stride = (w as usize)
        .checked_mul(bpp as usize)?
        .checked_add(31)?
        / 32
        * 4;
    let data_bytes = stride.checked_mul(h as usize)?;
    if pixel_off.checked_add(data_bytes)? > dib.len() {
        return None;
    }
    let extract_chan = |pix: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let maxv = (mask >> shift) as u64;
        if maxv == 0 {
            0
        } else {
            let val = ((pix & mask) >> shift) as u64;
            ((val * 255) / maxv).min(255) as u8
        }
    };
    let custom_masks = hdr.biCompression == 3 && (r_mask != 0x00ff_0000 || g_mask != 0x0000_ff00 || b_mask != 0x0000_00ff);
    let top_down = hdr.biHeight < 0;
    let tw = 44u32;
    let th = 44u32;
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th {
        let sy = ((y as u64 * h as u64) / th as u64) as usize;
        let row_idx = if top_down { sy } else { h as usize - 1 - sy };
        let row_off = pixel_off + row_idx * stride;
        for x in 0..tw {
            let sx = ((x as u64 * w as u64) / tw as u64) as usize;
            let dst = ((y * tw + x) * 4) as usize;
            if bpp == 32 {
                let src = row_off + sx * 4;
                if custom_masks {
                    let px = u32::from_le_bytes([dib[src], dib[src + 1], dib[src + 2], dib[src + 3]]);
                    out[dst] = extract_chan(px, b_mask);
                    out[dst + 1] = extract_chan(px, g_mask);
                    out[dst + 2] = extract_chan(px, r_mask);
                } else {
                    out[dst] = dib[src];
                    out[dst + 1] = dib[src + 1];
                    out[dst + 2] = dib[src + 2];
                }
                out[dst + 3] = 255;
            } else {
                let src = row_off + sx * 3;
                out[dst] = dib[src];
                out[dst + 1] = dib[src + 1];
                out[dst + 2] = dib[src + 2];
                out[dst + 3] = 255;
            }
        }
    }
    Some((w, h, (crate::draw::next_bitmap_id(), tw, th, out)))
}

impl ClipboardHistory {
    pub fn attach(&mut self, hwnd: HWND, enabled: bool) {
        self.hwnd = hwnd;
        self.enabled = enabled;
        if self.fmt_exclude == 0 {
            unsafe {
                self.fmt_exclude =
                    RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
                self.fmt_viewer_ignore = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
                self.fmt_can_history =
                    RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
            }
        }
        if enabled && !self.registered && !hwnd.is_invalid() {
            self.registered = unsafe { AddClipboardFormatListener(hwnd).is_ok() };
        } else if !enabled && self.registered {
            unsafe {
                let _ = RemoveClipboardFormatListener(hwnd);
            }
            self.registered = false;
        }
    }

    pub fn load_from(&mut self, dir: &Path) {
        let path = dir.join("clipboard-history.json");
        let Ok(meta) = std::fs::metadata(&path) else {
            return;
        };
        if meta.len() > 8 * 1024 * 1024 {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        let Some(arr) = val.as_array() else { return };
        for item in arr.iter().rev().take(MAX_ITEMS) {
            let text = item["text"].as_str().unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            let kind = match item["kind"].as_str().unwrap_or("text") {
                "files" => ClipKind::Files,
                _ => classify_text(text),
            };
            self.push(text.to_owned(), kind);
            if item["pinned"].as_bool() == Some(true)
                && let Some(front) = self.entries.front_mut()
            {
                front.pinned = true;
            }
        }
        self.dirty = false;
    }

    pub fn save_to(&self, dir: &Path) {
        let items: Vec<Value> = self
            .entries
            .iter()
            .filter(|e| e.kind != ClipKind::Image)
            .take(MAX_ITEMS)
            .map(|e| {
                json!({
                    "text": e.text,
                    "kind": if e.kind == ClipKind::Files { "files" } else { "text" },
                    "pinned": e.pinned,
                })
            })
            .collect();
        let _ = crate::config::write(&dir.join("clipboard-history.json"), &Value::Array(items));
    }

    pub fn flush_if_dirty(&mut self, dir: &Path) {
        if self.dirty {
            self.dirty = false;
            self.save_to(dir);
        }
    }

    pub fn on_update(&mut self) {
        if !self.enabled {
            return;
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        if self.ignore_seq == Some(seq) {
            self.ignore_seq = None;
            return;
        }
        self.ignore_seq = None;
        let Some(captured) = self.read_clipboard() else {
            return;
        };
        match captured {
            Captured::Text(text, kind) => self.push(text, kind),
            Captured::Image(dib, w, h, thumb) => self.push_image(dib, w, h, thumb),
        }
    }

    pub fn push(&mut self, text: String, kind: ClipKind) {
        let trimmed = text.trim();
        if trimmed.is_empty() || text.len() > 65536 {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|e| e.text == text && e.kind == kind) {
            let mut item = self.entries.remove(pos).unwrap();
            item.id = self.next_id;
            self.next_id += 1;
            self.entries.push_front(item);
            self.dirty = true;
            return;
        }
        let preview = if kind == ClipKind::Files {
            let count = text.lines().count();
            let first = text
                .lines()
                .next()
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("文件");
            if count > 1 {
                format!("{first} 等 {count} 个文件")
            } else {
                first.to_owned()
            }
        } else {
            trimmed
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .chars()
                .take(80)
                .collect()
        };
        let entry = ClipEntry {
            id: self.next_id,
            text,
            preview,
            kind,
            pinned: false,
            dib: None,
            thumb: None,
        };
        self.next_id += 1;
        self.entries.push_front(entry);
        self.dirty = true;
        self.trim();
    }

    fn push_image(&mut self, dib: Vec<u8>, w: u32, h: u32, thumb: (u64, u32, u32, Vec<u8>)) {
        if let Some(front) = self.entries.front()
            && front.dib.as_deref() == Some(dib.as_slice())
        {
            return;
        }
        let preview = format!("图片截图 ({w} × {h})");
        let entry = ClipEntry {
            id: self.next_id,
            text: preview.clone(),
            preview,
            kind: ClipKind::Image,
            pinned: false,
            dib: Some(dib),
            thumb: Some(thumb),
        };
        self.next_id += 1;
        self.entries.push_front(entry);
        // 先统计所有已置顶图片占用的内存，再按张数上限与总内存上限（64 MB）淘汰旧非置顶图片
        let pinned_bytes: usize = self
            .entries
            .iter()
            .filter(|e| e.kind == ClipKind::Image && e.pinned)
            .map(|e| e.dib.as_ref().map_or(0, Vec::len))
            .sum();
        let mut img_count = 0usize;
        let mut total_bytes = pinned_bytes;
        self.entries.retain(|e| {
            if e.kind == ClipKind::Image {
                if e.pinned {
                    true
                } else {
                    let sz = e.dib.as_ref().map_or(0, Vec::len);
                    img_count += 1;
                    let keep = img_count <= MAX_IMAGES_KEPT
                        && total_bytes.saturating_add(sz) <= MAX_IMAGE_TOTAL_BYTES;
                    if keep {
                        total_bytes = total_bytes.saturating_add(sz);
                    }
                    keep
                }
            } else {
                true
            }
        });
        self.trim();
    }

    fn trim(&mut self) {
        while self.entries.len() > MAX_ITEMS {
            if let Some(pos) = self.entries.iter().rposition(|e| !e.pinned) {
                self.entries.remove(pos);
            } else {
                break;
            }
        }
    }

    pub fn items(&self) -> Vec<&ClipEntry> {
        let mut out: Vec<&ClipEntry> = self.entries.iter().filter(|e| e.pinned).collect();
        out.extend(self.entries.iter().filter(|e| !e.pinned));
        out
    }

    pub fn copy_back(&mut self, id: u64) -> bool {
        let Some(entry) = self.entries.iter().find(|e| e.id == id).cloned() else {
            return false;
        };
        let ok = match entry.kind {
            ClipKind::Image => entry
                .dib
                .as_ref()
                .is_some_and(|dib| copy_dib_raw(self.hwnd, dib)),
            ClipKind::Files => {
                let existing: Vec<String> = entry
                    .text
                    .lines()
                    .filter(|p| !p.is_empty() && Path::new(p).exists())
                    .map(str::to_owned)
                    .collect();
                (!existing.is_empty() && copy_files_hdrop(self.hwnd, &existing))
                    || os::copy_text(self.hwnd, &entry.text)
            }
            _ => os::copy_text(self.hwnd, &entry.text),
        };
        if ok {
            self.ignore_seq = Some(unsafe { GetClipboardSequenceNumber() });
        }
        ok
    }

    pub fn toggle_pin(&mut self, id: u64) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.pinned = !e.pinned;
            self.dirty = true;
        }
    }

    pub fn remove(&mut self, id: u64) {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() != before {
            self.dirty = true;
        }
    }

    pub fn clear_unpinned(&mut self) {
        let before = self.entries.len();
        self.entries.retain(|e| e.pinned);
        if self.entries.len() != before {
            self.dirty = true;
        }
    }

    fn read_clipboard(&self) -> Option<Captured> {
        unsafe {
            let mut opened = false;
            for attempt in 0..4 {
                if OpenClipboard(Some(self.hwnd)).is_ok() {
                    opened = true;
                    break;
                }
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            if !opened {
                return None;
            }
            let result = (|| {
                if (self.fmt_exclude != 0 && IsClipboardFormatAvailable(self.fmt_exclude).is_ok())
                    || (self.fmt_viewer_ignore != 0
                        && IsClipboardFormatAvailable(self.fmt_viewer_ignore).is_ok())
                {
                    return None;
                }
                if self.fmt_can_history != 0
                    && IsClipboardFormatAvailable(self.fmt_can_history).is_ok()
                {
                    // 隐私格式存在但锁内存失败或数据不完整时 fail-closed，绝不冒险收录密码
                    let allowed = if let Ok(h) = GetClipboardData(self.fmt_can_history) {
                        let handle = HGLOBAL(h.0);
                        if GlobalSize(handle) >= size_of::<u32>() {
                            let ptr = GlobalLock(handle).cast::<u32>();
                            if !ptr.is_null() {
                                let v = std::ptr::read_unaligned(ptr);
                                let _ = GlobalUnlock(handle);
                                v != 0
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !allowed {
                        return None;
                    }
                }
                // 优先读取文件列表（CF_HDROP = 15）
                if IsClipboardFormatAvailable(15).is_ok()
                    && let Ok(h) = GetClipboardData(15)
                {
                    let hdrop = HDROP(h.0);
                    let count = DragQueryFileW(hdrop, u32::MAX, None);
                    if count > 0 {
                        let mut paths = Vec::new();
                        for i in 0..count.min(256) {
                            let len = DragQueryFileW(hdrop, i, None);
                            if len > 0 {
                                let mut buf = vec![0u16; len as usize + 1];
                                DragQueryFileW(hdrop, i, Some(&mut buf));
                                paths.push(String::from_utf16_lossy(&buf[..len as usize]));
                            }
                        }
                        if !paths.is_empty() {
                            return Some(Captured::Text(paths.join("\n"), ClipKind::Files));
                        }
                    }
                }
                let has_dib = IsClipboardFormatAvailable(8).is_ok();
                // 其次读取 Unicode 文本（CF_UNICODETEXT = 13）；若同时带图片且文本仅为空白或图片链接，优先抓图
                let mut text_fallback = None;
                if let Ok(h) = GetClipboardData(13) {
                    let handle = HGLOBAL(h.0);
                    let ptr = GlobalLock(handle).cast::<u16>();
                    if !ptr.is_null() {
                        let len = (GlobalSize(handle) / 2).min(32768);
                        let slice = std::slice::from_raw_parts(ptr, len);
                        let end = slice.iter().position(|&v| v == 0).unwrap_or(slice.len());
                        let text = String::from_utf16_lossy(&slice[..end]);
                        let _ = GlobalUnlock(handle);
                        let trimmed = text.trim();
                        let kind = classify_text(&text);
                        let prefer_dib = has_dib
                            && (trimmed.is_empty()
                                || (kind == ClipKind::Link && !trimmed.contains('\n')));
                        if !prefer_dib {
                            return Some(Captured::Text(text, kind));
                        }
                        if !trimmed.is_empty() {
                            text_fallback = Some(Captured::Text(text, kind));
                        }
                    }
                }
                // 最后读取图片截图（CF_DIB = 8）
                if has_dib && let Ok(h) = GetClipboardData(8) {
                    let handle = HGLOBAL(h.0);
                    let sz = GlobalSize(handle);
                    if sz >= size_of::<BITMAPINFOHEADER>() && sz <= MAX_DIB_BYTES {
                        let ptr = GlobalLock(handle).cast::<u8>();
                        if !ptr.is_null() {
                            let dib = std::slice::from_raw_parts(ptr, sz).to_vec();
                            let _ = GlobalUnlock(handle);
                            if let Some((w, h, thumb)) = make_dib_thumb(&dib) {
                                return Some(Captured::Image(dib, w, h, thumb));
                            }
                        }
                    }
                }
                text_fallback
            })();
            let _ = CloseClipboard();
            result
        }
    }
}

enum Captured {
    Text(String, ClipKind),
    Image(Vec<u8>, u32, u32, (u64, u32, u32, Vec<u8>)),
}

pub fn classify_text(text: &str) -> ClipKind {
    let t = text.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return ClipKind::Link;
    }
    if let Some(hex) = t.strip_prefix('#')
        && hex.len() == 6
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(rgb) = u32::from_str_radix(hex, 16)
    {
        return ClipKind::Color(rgb);
    }
    ClipKind::Text
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipDown {
    Clear,
    Tab(usize),
    Remove(u64),
    Pin(u64),
    Paste(u64),
}

/// 可视化剪贴板历史浮窗面板（支持分类筛选、置顶、删除、滚轮浏览与点击自动粘贴）。
#[derive(Default)]
pub struct ClipboardPanel {
    tab: usize, // 0 全部, 1 文本, 2 图片, 3 链接, 4 文件
    scroll: usize,
    selected: usize,
    hover_row: Option<usize>,
    hover_tab: Option<usize>,
    hover_clear: bool,
    down: Option<ClipDown>,
    pub pasted_id: Option<u64>,
}

const TABS: [&str; 5] = ["全部", "文本", "图片", "链接", "文件"];

impl ClipboardPanel {
    fn filtered<'a>(&self, hist: &'a ClipboardHistory) -> Vec<&'a ClipEntry> {
        hist.items()
            .into_iter()
            .filter(|e| match self.tab {
                1 => matches!(e.kind, ClipKind::Text | ClipKind::Color(_)),
                2 => e.kind == ClipKind::Image,
                3 => e.kind == ClipKind::Link,
                4 => e.kind == ClipKind::Files,
                _ => true,
            })
            .collect()
    }

    pub fn draw(&mut self, c: &Canvas, hist: &ClipboardHistory) {
        c.text("剪贴板历史", 20., 12., 180., 32., 16., c.fg, true);
        c.fill(
            c.w - 92.,
            14.,
            74.,
            26.,
            10.,
            if self.hover_clear {
                mix(c.card, c.accent, 0.22)
            } else {
                c.card
            },
        );
        c.center("清空未置顶", c.w - 92., 14., 74., 26., 11., c.accent, false);

        // 顶部分类标签栏
        let tw = (c.w - 40.) / TABS.len() as f32;
        for (i, label) in TABS.iter().enumerate() {
            let tx = 20. + i as f32 * tw;
            let active = i == self.tab;
            let hot = self.hover_tab == Some(i);
            c.fill(
                tx + 2.,
                48.,
                tw - 4.,
                26.,
                9.,
                if active {
                    mix(c.card, c.accent, 0.24)
                } else if hot {
                    c.card
                } else {
                    c.bg
                },
            );
            c.center(
                label,
                tx + 2.,
                48.,
                tw - 4.,
                26.,
                11.5,
                if active { c.accent } else { c.sub },
                active,
            );
        }

        let list = self.filtered(hist);
        self.selected = self.selected.min(list.len().saturating_sub(1));
        self.scroll = self.scroll.min(list.len().saturating_sub(6));
        if list.is_empty() {
            c.icon("\u{e77f}", 0., 140., c.w, 42., 30., c.sub);
            c.center("暂无该分类剪贴板记录", 20., 188., c.w - 40., 24., 13.5, c.sub, false);
            c.center("复制文本、图片或文件后自动收录 · Alt+V 随时唤出", 20., 214., c.w - 40., 20., 11., c.sub, false);
            return;
        }
        for (slot, entry) in list.iter().skip(self.scroll).take(6).enumerate() {
            let idx = self.scroll + slot;
            let y = 84. + slot as f32 * 50.;
            let hot = self.hover_row == Some(idx) || (self.hover_row.is_none() && self.selected == idx);
            c.fill(
                16.,
                y,
                c.w - 32.,
                46.,
                11.,
                if hot {
                    mix(c.card, c.accent, 0.16)
                } else {
                    c.card
                },
            );
            match entry.kind {
                ClipKind::Color(rgb) => {
                    c.fill(26., y + 11., 24., 24., 12., rgb);
                    c.border(26., y + 11., 24., 24., 12., c.fg, 0.25, 1.);
                }
                ClipKind::Image => {
                    if let Some((id, tw, th, bytes)) = &entry.thumb {
                        let clipped = c.push_rounded_clip(24., y + 7., 32., 32., 6.);
                        c.image_cached(*id, bytes, *tw, *th, 24., y + 7., 32., 32.);
                        if clipped {
                            c.pop_rounded_clip();
                        }
                    } else {
                        c.icon("\u{e91b}", 24., y, 30., 46., 16., c.accent);
                    }
                }
                ClipKind::Link => c.icon("\u{e71b}", 24., y, 30., 46., 15., c.accent),
                ClipKind::Files => c.icon("\u{e838}", 24., y, 30., 46., 15., c.accent),
                ClipKind::Text => c.icon("\u{e8c8}", 24., y, 30., 46., 15., c.sub),
            }
            c.text(&entry.preview, 62., y + 5., c.w - 134., 20., 13., c.fg, entry.pinned);
            let sub = match entry.kind {
                ClipKind::Image => "图片 · 点击自动粘贴",
                ClipKind::Files => "文件 · 点击回写可粘贴",
                ClipKind::Link => "链接 · 点击自动粘贴",
                ClipKind::Color(_) => "色值 · 点击自动粘贴",
                ClipKind::Text => "文本 · 点击自动粘贴",
            };
            c.text(sub, 62., y + 25., c.w - 134., 16., 11., c.sub, false);
            c.center(
                if entry.pinned { "★" } else { "☆" },
                c.w - 72.,
                y,
                26.,
                46.,
                13.,
                if entry.pinned { c.accent } else { c.sub },
                entry.pinned,
            );
            c.center("×", c.w - 44., y, 26., 46., 12., c.sub, false);
        }
        c.text(
            &format!("共 {} 条 · 点击即回写并粘贴 · ☆ 置顶 · × 删除", list.len()),
            20.,
            c.h - 26.,
            c.w - 40.,
            18.,
            11.,
            c.sub,
            false,
        );
    }

    pub fn event(
        &mut self,
        msg: u32,
        w: WPARAM,
        x: f32,
        y: f32,
        width: f32,
        hist: &mut ClipboardHistory,
    ) -> bool {
        let ids: Vec<u64> = self.filtered(hist).into_iter().map(|e| e.id).collect();
        let clear_hit = x >= width - 92. && x <= width - 18. && (14. ..40.).contains(&y);
        let tab_hit = if (48. ..74.).contains(&y) && (20. ..width - 20.).contains(&x) {
            let tw = (width - 40.) / TABS.len() as f32;
            let idx = ((x - 20.) / tw) as usize;
            (idx < TABS.len()).then_some(idx)
        } else {
            None
        };
        let row_hit = if y >= 84. && y < 84. + 6. * 50. && (16. ..width - 16.).contains(&x) {
            let idx = self.scroll + ((y - 84.) / 50.) as usize;
            (idx < ids.len()).then_some(idx)
        } else {
            None
        };
        let hit_action = if clear_hit {
            Some(ClipDown::Clear)
        } else if let Some(t) = tab_hit {
            Some(ClipDown::Tab(t))
        } else if let Some(i) = row_hit
            && let Some(&id) = ids.get(i)
        {
            if x >= width - 46. {
                Some(ClipDown::Remove(id))
            } else if x >= width - 74. {
                Some(ClipDown::Pin(id))
            } else {
                Some(ClipDown::Paste(id))
            }
        } else {
            None
        };
        match msg {
            WM_LBUTTONDOWN => {
                self.down = hit_action;
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                self.down = None;
            }
            WM_MOUSEMOVE => {
                self.hover_clear = clear_hit;
                self.hover_tab = tab_hit;
                self.hover_row = row_hit;
                if let Some(i) = row_hit {
                    self.selected = i;
                }
            }
            WM_KEYDOWN => {
                let vk = VIRTUAL_KEY(w.0 as u16);
                match vk {
                    VK_ESCAPE => return true,
                    VK_UP if !ids.is_empty() => {
                        self.hover_row = None;
                        self.selected = (self.selected + ids.len() - 1) % ids.len();
                        if self.selected < self.scroll {
                            self.scroll = self.selected;
                        } else if self.selected >= self.scroll + 6 {
                            self.scroll = self.selected.saturating_sub(5);
                        }
                    }
                    VK_DOWN if !ids.is_empty() => {
                        self.hover_row = None;
                        self.selected = (self.selected + 1) % ids.len();
                        if self.selected < self.scroll {
                            self.scroll = self.selected;
                        } else if self.selected >= self.scroll + 6 {
                            self.scroll = self.selected.saturating_sub(5);
                        }
                    }
                    VK_RETURN => {
                        let pick = self.hover_row.unwrap_or(self.selected);
                        if let Some(&id) = ids.get(pick) {
                            if hist.copy_back(id) {
                                self.pasted_id = Some(id);
                            }
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            WM_MOUSEWHEEL => {
                let delta = (w.0 >> 16) as i16;
                let max_s = ids.len().saturating_sub(6);
                if delta < 0 {
                    self.scroll = (self.scroll + 1).min(max_s);
                } else {
                    self.scroll = self.scroll.saturating_sub(1);
                }
            }
            WM_LBUTTONUP => {
                let down = self.down.take();
                if down.is_some() && down == hit_action {
                    match down.unwrap() {
                        ClipDown::Clear => {
                            hist.clear_unpinned();
                            self.scroll = 0;
                            self.selected = 0;
                        }
                        ClipDown::Tab(t) => {
                            self.tab = t;
                            self.scroll = 0;
                            self.selected = 0;
                        }
                        ClipDown::Remove(id) => hist.remove(id),
                        ClipDown::Pin(id) => hist.toggle_pin(id),
                        ClipDown::Paste(id) => {
                            if hist.copy_back(id) {
                                self.pasted_id = Some(id);
                            }
                            return true;
                        }
                    }
                }
            }
            WM_RBUTTONUP => {
                if let Some(i) = row_hit
                    && let Some(&id) = ids.get(i)
                {
                    hist.toggle_pin(id);
                }
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_links_colors_and_deduplicates_history() {
        assert_eq!(classify_text("https://akiyuki.cn"), ClipKind::Link);
        assert_eq!(classify_text("#FFB995"), ClipKind::Color(0xffb995));
        assert_eq!(classify_text("普通文本"), ClipKind::Text);
        let mut hist = ClipboardHistory::default();
        hist.push("第一条".into(), ClipKind::Text);
        hist.push("第二条".into(), ClipKind::Text);
        hist.push("第一条".into(), ClipKind::Text);
        let list = hist.items();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].text, "第一条");
        hist.toggle_pin(list[1].id);
        let list2 = hist.items();
        assert_eq!(list2[0].text, "第二条");
    }

    #[test]
    fn make_dib_thumb_supports_v5_bitfields_high_masks_and_rejects_jpeg() {
        // 构造 BITMAPV5HEADER (124B) + BI_BITFIELDS (3) + 高位掩码 0xFF00_0000（不应溢出）
        let mut dib = vec![0u8; 124 + 4];
        dib[0..4].copy_from_slice(&124u32.to_le_bytes()); // biSize
        dib[4..8].copy_from_slice(&1i32.to_le_bytes()); // biWidth = 1
        dib[8..12].copy_from_slice(&1i32.to_le_bytes()); // biHeight = 1
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes = 1
        dib[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount = 32
        dib[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        // V5 内嵌通道掩码：R=0xFF00_0000, G=0x00FF_0000, B=0x0000_FF00
        dib[40..44].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        dib[44..48].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dib[48..52].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        // 像素：R=0xAA, G=0x55, B=0x11 -> u32 = 0xAA55_1100
        dib[124..128].copy_from_slice(&0xAA55_1100u32.to_le_bytes());
        let (w, h, (_, _, _, px)) = make_dib_thumb(&dib).expect("V5 BI_BITFIELDS should decode");
        assert_eq!((w, h), (1, 1));
        assert_eq!(&px[0..4], &[0x11, 0x55, 0xAA, 255]);

        // BI_JPEG (4) 必须被拒绝
        dib[16..20].copy_from_slice(&4u32.to_le_bytes());
        assert!(make_dib_thumb(&dib).is_none());

        // 负宽度必须被拒绝
        dib[16..20].copy_from_slice(&0u32.to_le_bytes());
        dib[4..8].copy_from_slice(&(-4i32).to_le_bytes());
        assert!(make_dib_thumb(&dib).is_none());
    }
}
