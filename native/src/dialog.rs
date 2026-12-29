//! 设计系统 2.0 统一原生 Direct2D 自绘圆角模态对话框：
//! 彻底取代刺眼白底 Win32 `MessageBoxW`，与 6 套内置主题/深浅模式无缝一致，
//! 支持键盘 Enter 确认 / Esc 取消、高 DPI 自适应、平滑按钮悬停反馈与安全模态循环。
use crate::{
    draw::{Canvas, mix},
    os,
};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            Input::KeyboardAndMouse::{
                EnableWindow, GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
                VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
            },
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

static THEME_MODE: AtomicI32 = AtomicI32::new(0);
static THEME_PRESET: AtomicI32 = AtomicI32::new(0);

/// 在主题设置更新时同步全局模态对话框样式（零锁原子变量）。
pub fn sync_theme(theme_mode: i32, theme_preset: i32) {
    THEME_MODE.store(theme_mode, Ordering::Relaxed);
    THEME_PRESET.store(theme_preset, Ordering::Relaxed);
}

struct DialogState {
    hwnd: HWND,
    canvas: Canvas,
    point: POINT,
    title: String,
    lines: Vec<String>,
    visible_lines: usize,
    scroll: usize,
    confirm: bool,
    hover: u8,     // 0 none, 1 ok, 2 cancel
    down: u8,
    focus_btn: u8, // 1 ok, 2 cancel（危险确认默认焦点在取消，等效 MB_DEFBUTTON2）
    opened_at: Instant,
    tracking: bool,
    result: Option<bool>,
}

thread_local! {
    static ACTIVE_DLG: RefCell<Option<DialogState>> = const { RefCell::new(None) };
    static CLASS_READY: RefCell<bool> = const { RefCell::new(false) };
}

fn ensure_class() -> bool {
    CLASS_READY.with(|c| {
        if *c.borrow() {
            return true;
        }
        unsafe {
            let Ok(h) = GetModuleHandleW(None) else {
                return false;
            };
            let wc = WNDCLASSW {
                lpfnWndProc: Some(dlg_proc),
                hInstance: h.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("YukiDesk.Dialog.2"),
                ..Default::default()
            };
            let ok = RegisterClassW(&wc) != 0
                || GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
            *c.borrow_mut() = ok;
            ok
        }
    })
}

fn wrap_lines(c: &Canvas, text: &str, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for ch in para.chars() {
            cur.push(ch);
            if c.measure(&cur, 13.5) > max_w && cur.chars().count() > 1 {
                cur.pop();
                out.push(cur);
                cur = ch.to_string();
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out.truncate(160);
    out
}

impl DialogState {
    fn draw(&self) {
        let c = &self.canvas;
        let (w, h) = (c.w, c.h);
        c.start();
        c.draw_surface(8., 6., w - 16., h - 16., 18., 2.6, 0.98);
        c.text_w(&self.title, 28., 22., w - 56., 28., 16., c.fg, 700);
        let text_w = if self.lines.len() > self.visible_lines {
            w - 64.
        } else {
            w - 56.
        };
        for (i, line) in self
            .lines
            .iter()
            .skip(self.scroll)
            .take(self.visible_lines)
            .enumerate()
        {
            c.text(line, 28., 58. + i as f32 * 22., text_w, 22., 13.5, c.sub, false);
        }
        if self.lines.len() > self.visible_lines {
            let track_h = self.visible_lines as f32 * 22.;
            let max_scroll = self.lines.len() - self.visible_lines;
            let thumb_h = (track_h * self.visible_lines as f32 / self.lines.len() as f32)
                .clamp(24., track_h);
            let ty = 58. + (track_h - thumb_h) * (self.scroll as f32 / max_scroll.max(1) as f32);
            c.tint(w - 22., 58., 4., track_h, 2., c.fg, 0.08);
            c.tint(w - 22., ty, 4., thumb_h, 2., c.accent, 0.55);
        }
        let by = h - 62.;
        if self.confirm {
            let cx = w - 216.;
            let okx = w - 114.;
            c.fill(
                cx,
                by,
                92.,
                34.,
                17.,
                if self.hover == 2 { c.line } else { c.card },
            );
            if self.focus_btn == 2 {
                c.border(cx + 0.5, by + 0.5, 91., 33., 16.5, c.accent, 0.85, 1.5);
            }
            c.center("取消", cx, by, 92., 34., 13., c.fg, self.focus_btn == 2);

            let ok_bg = if self.hover == 1 {
                mix(c.accent, c.fg, 0.14)
            } else {
                c.accent
            };
            let ok_ink = if crate::draw::wcag_contrast(ok_bg, 0xffffff)
                >= crate::draw::wcag_contrast(ok_bg, 0x16161c)
            {
                0xffffff
            } else {
                0x16161c
            };
            c.fill(okx, by, 92., 34., 17., ok_bg);
            if self.focus_btn == 1 {
                c.border(okx - 1.5, by - 1.5, 95., 37., 18.5, c.fg, 0.72, 1.5);
            }
            c.center("确定", okx, by, 92., 34., 13., ok_ink, true);
        } else {
            let okx = w - 118.;
            let ok_bg = if self.hover == 1 {
                mix(c.accent, c.fg, 0.14)
            } else {
                c.accent
            };
            let ok_ink = if crate::draw::wcag_contrast(ok_bg, 0xffffff)
                >= crate::draw::wcag_contrast(ok_bg, 0x16161c)
            {
                0xffffff
            } else {
                0x16161c
            };
            c.fill(okx, by, 94., 34., 17., ok_bg);
            c.center("知道了", okx, by, 94., 34., 13., ok_ink, true);
        }
        let _ = c.end().and_then(|_| c.present(self.hwnd, self.point, 255));
    }

    fn hit(&self, x: f32, y: f32) -> u8 {
        let by = self.canvas.h - 62.;
        if !(by..by + 34.).contains(&y) {
            return 0;
        }
        let w = self.canvas.w;
        if self.confirm {
            if (w - 114. ..w - 22.).contains(&x) {
                1
            } else if (w - 216. ..w - 124.).contains(&x) {
                2
            } else {
                0
            }
        } else if (w - 118. ..w - 24.).contains(&x) {
            1
        } else {
            0
        }
    }
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let handled = ACTIVE_DLG.with(|slot| {
        let Ok(mut guard) = slot.try_borrow_mut() else {
            return false;
        };
        let Some(dlg) = guard.as_mut() else {
            return false;
        };
        if dlg.hwnd != hwnd {
            return false;
        }
        match msg {
            WM_MOUSEMOVE => {
                if !dlg.tracking {
                    use windows::Win32::UI::Input::KeyboardAndMouse::{
                        TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
                    };
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    dlg.tracking = unsafe { TrackMouseEvent(&mut tme).is_ok() };
                }
                let r = os::bounds(hwnd);
                let p = os::cursor();
                let x = (p.x - r.left) as f32 / dlg.canvas.dpi;
                let y = (p.y - r.top) as f32 / dlg.canvas.dpi;
                let h = dlg.hit(x, y);
                if h != dlg.hover {
                    dlg.hover = h;
                    dlg.draw();
                }
                true
            }
            WM_MOUSELEAVE => {
                dlg.tracking = false;
                if dlg.hover != 0 {
                    dlg.hover = 0;
                    dlg.draw();
                }
                true
            }
            WM_LBUTTONDOWN => {
                let r = os::bounds(hwnd);
                let p = os::cursor();
                let x = (p.x - r.left) as f32 / dlg.canvas.dpi;
                let y = (p.y - r.top) as f32 / dlg.canvas.dpi;
                dlg.down = dlg.hit(x, y);
                if dlg.down != 0 {
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                }
                true
            }
            WM_LBUTTONUP => {
                if unsafe { GetCapture() } == hwnd {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                let r = os::bounds(hwnd);
                let p = os::cursor();
                let x = (p.x - r.left) as f32 / dlg.canvas.dpi;
                let y = (p.y - r.top) as f32 / dlg.canvas.dpi;
                let hit = dlg.hit(x, y);
                let down = std::mem::replace(&mut dlg.down, 0);
                if hit != 0 && hit == down {
                    match hit {
                        1 => dlg.result = Some(true),
                        2 => dlg.result = Some(false),
                        _ => {}
                    }
                }
                true
            }
            WM_CAPTURECHANGED => {
                dlg.down = 0;
                true
            }
            WM_MOUSEWHEEL => {
                if dlg.lines.len() > dlg.visible_lines {
                    let delta = (w.0 >> 16) as i16;
                    let max_scroll = dlg.lines.len() - dlg.visible_lines;
                    let next = if delta > 0 {
                        dlg.scroll.saturating_sub(2)
                    } else {
                        (dlg.scroll + 2).min(max_scroll)
                    };
                    if next != dlg.scroll {
                        dlg.scroll = next;
                        dlg.draw();
                    }
                }
                true
            }
            WM_KEYDOWN => {
                let vk = windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(w.0 as u16);
                let is_repeat = (l.0 & (1 << 30)) != 0;
                if vk == VK_ESCAPE {
                    dlg.result = Some(!dlg.confirm);
                    true
                } else if matches!(vk, VK_TAB | VK_LEFT | VK_RIGHT) && dlg.confirm {
                    dlg.focus_btn = if dlg.focus_btn == 1 { 2 } else { 1 };
                    dlg.draw();
                    true
                } else if matches!(vk, VK_RETURN | VK_SPACE) {
                    // 防误触：屏蔽按键自动重复及弹窗打开 250ms 内的残余回车（例如 Spotlight 触发关机确认）。
                    if !is_repeat && dlg.opened_at.elapsed() >= Duration::from_millis(250) {
                        dlg.result = Some(dlg.focus_btn == 1);
                    }
                    true
                } else {
                    false
                }
            }
            WM_CLOSE => {
                dlg.result = Some(false);
                true
            }
            WM_DESTROY => {
                if dlg.result.is_none() {
                    dlg.result = Some(false);
                }
                false
            }
            _ => false,
        }
    });
    if handled {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }
}

/// 展示设计系统 2.0 主题自适应圆角模态卡片；无法创建时返回 `None` 供上层回退。
pub fn show(owner: HWND, title: &str, text: &str, confirm: bool) -> Option<bool> {
    if cfg!(test) || std::env::var_os("YUKIDESK_PROFILE").is_some() {
        return None;
    }
    if ACTIVE_DLG.with(|s| s.borrow().is_some()) || !ensure_class() {
        return None;
    }
    let owner_valid = !owner.is_invalid()
        && unsafe { IsWindow(Some(owner)).as_bool() && IsWindowVisible(owner).as_bool() }
        && unsafe { (GetWindowLongW(owner, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0) == 0 };
    let owner_rect = owner_valid.then(|| os::bounds(owner));
    let work = {
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
            MonitorFromWindow,
        };
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mon = unsafe {
            if owner_valid {
                MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromPoint(os::cursor(), MONITOR_DEFAULTTONEAREST)
            }
        };
        if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
            mi.rcWork
        } else {
            os::primary()
        }
    };
    let dpi = os::dpi_for_rect(work).clamp(1., 3.);
    let w_dip = 436f32;
    let probe = Canvas::new((w_dip * dpi).round() as i32, (200. * dpi).round() as i32, dpi).ok()?;
    let lines = wrap_lines(&probe, text, w_dip - 64.);
    let visible_lines = lines.len().clamp(1, 14);
    let h_dip = (138. + visible_lines as f32 * 22.).clamp(168., 460.);
    let pw = (w_dip * dpi).round() as i32;
    let ph = (h_dip * dpi).round() as i32;
    let mut canvas = Canvas::new(pw, ph, dpi).ok()?;
    let dark = os::dark(THEME_MODE.load(Ordering::Relaxed));
    let preset = THEME_PRESET.load(Ordering::Relaxed);
    canvas.apply_theme_params(dark, preset, None, "");

    // 若 owner 是矮窄顶栏（高度小于对话框），改为相对当前屏幕工作区居中，绝不截出屏幕上沿。
    let anchor = owner_rect
        .filter(|r| (r.bottom - r.top) >= ph && (r.right - r.left) >= pw)
        .unwrap_or(work);
    let max_x = (work.right - pw - 8).max(work.left + 8);
    let max_y = (work.bottom - ph - 8).max(work.top + 8);
    let cx = (anchor.left + ((anchor.right - anchor.left) - pw) / 2).clamp(work.left + 8, max_x);
    let cy = (anchor.top + ((anchor.bottom - anchor.top) - ph) / 2).clamp(work.top + 8, max_y);
    let point = POINT { x: cx, y: cy };

    let hinst = unsafe { GetModuleHandleW(None).ok()? };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("YukiDesk.Dialog.2"),
            w!("YukiDesk"),
            WS_POPUP,
            point.x,
            point.y,
            pw,
            ph,
            owner_valid.then_some(owner),
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?
    };

    let state = DialogState {
        hwnd,
        canvas,
        point,
        title: title.to_owned(),
        lines,
        visible_lines,
        scroll: 0,
        confirm,
        hover: 0,
        down: 0,
        focus_btn: if confirm { 2 } else { 1 },
        opened_at: Instant::now(),
        tracking: false,
        result: None,
    };
    state.draw();
    ACTIVE_DLG.with(|s| *s.borrow_mut() = Some(state));

    let disable_owner = owner_valid;
    unsafe {
        if disable_owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }

    let mut msg = MSG::default();
    let mut out = false;
    loop {
        if let Some(res) = ACTIVE_DLG.with(|s| s.borrow().as_ref().and_then(|d| d.result)) {
            out = res;
            break;
        }
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            break;
        }
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret <= 0 {
            if ret == 0 {
                unsafe { PostQuitMessage(msg.wParam.0 as i32) };
            }
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    ACTIVE_DLG.with(|s| *s.borrow_mut() = None);
    unsafe {
        if disable_owner {
            let _ = EnableWindow(owner, true);
            let _ = SetForegroundWindow(owner);
        }
        let _ = DestroyWindow(hwnd);
    }
    Some(out)
}
