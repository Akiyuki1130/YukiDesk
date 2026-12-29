//! 桌面 Z 序和遮挡检测。只移动自身，从不重排 Explorer 或其他应用的窗口。
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, RECT},
        Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

fn cloaked(hwnd: HWND) -> bool {
    let mut flags = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut flags).cast(),
            size_of::<u32>() as u32,
        );
    }
    flags != 0
}

fn has(flags: u32, mask: WINDOW_EX_STYLE) -> bool {
    flags & mask.0 == mask.0
}

fn decoration(class: &[u16], ex: u32) -> bool {
    let named = |s: &str| class.iter().copied().eq(s.encode_utf16());
    if named("Progman") || named("WorkerW") || named("SHELLDLL_DefView") || named("SysListView32") {
        return true;
    }
    // 排除带正常任务栏入口的 WinUI 应用，避免把整个应用族误当成壁纸。
    has(ex, WS_EX_TOOLWINDOW)
        && !has(ex, WS_EX_APPWINDOW)
        && (has(ex, WS_EX_NOREDIRECTIONBITMAP) || named("WinUIDesktopWin32WindowClass"))
}

fn desktop(hwnd: HWND, ex: u32) -> bool {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) }.clamp(0, buf.len() as i32) as usize;
    decoration(&buf[..n], ex)
}
fn exstyle(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 }
}

enum Layer {
    Bar,
    Wallpaper,
    App(HWND),
    Topmost,
}

// GetWindow(..., GW_HWNDPREV) 从桌面向上查找。遇到的首个普通窗口才是
// SetWindowPos 的插入参照；使用 Progman 作为参照会把顶栏放到桌面下方。
fn anchor(layers: impl Iterator<Item = Layer>) -> Option<HWND> {
    let mut in_place = false;
    for layer in layers {
        match layer {
            Layer::Bar => in_place = true,
            Layer::Wallpaper => in_place = false,
            Layer::App(h) => return (!in_place).then_some(h),
            Layer::Topmost => break,
        }
    }
    (!in_place).then_some(HWND_TOP)
}

fn insertion_point(hwnd: HWND) -> Option<HWND> {
    unsafe {
        let mut h = GetShellWindow();
        if h.is_invalid() {
            h = FindWindowW(w!("Progman"), PCWSTR::null()).ok()?;
        }
        let mut pid = 0u32;
        let self_pid = std::process::id();
        // Z 序遍历期间窗口可能销毁或移动，限制搜索长度并限定在非置顶区域内。
        let above = std::iter::from_fn(move || {
            h = GetWindow(h, GW_HWNDPREV).ok()?;
            Some(h)
        })
        .take(512)
        .filter_map(move |h| {
            if h == hwnd {
                return Some(Layer::Bar);
            }
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return None;
            }
            // 跳过 YukiDesk 自身其他顶栏/辅助窗口，避免多屏 DComp 顶栏互判为壁纸每 3 秒无限互顶 Z 序。
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == self_pid {
                return None;
            }
            let ex = exstyle(h);
            if has(ex, WS_EX_TOPMOST) {
                return Some(Layer::Topmost);
            }
            if cloaked(h) {
                return None;
            }
            if desktop(h, ex) {
                Some(Layer::Wallpaper)
            } else {
                Some(Layer::App(h))
            }
        });
        anchor(above)
    }
}

pub fn pin(hwnd: HWND, top: bool) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        let raised = has(exstyle(hwnd), WS_EX_TOPMOST);
        if raised && !top {
            let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
        }
        // 托盘主动隐藏后不能因周期重钉再显示；Win+D 最小化则无焦点恢复。
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let after = if top {
            (!raised).then_some(HWND_TOPMOST)
        } else {
            insertion_point(hwnd)
        };
        if let Some(target) = after {
            let _ = SetWindowPos(hwnd, Some(target), 0, 0, 0, 0, flags | SWP_SHOWWINDOW);
        }
    }
}

#[cfg(test)]
fn probes(r: RECT) -> [windows::Win32::Foundation::POINT; 7] {
    use windows::Win32::Foundation::POINT;
    let w = (r.right - r.left).max(1);
    let h = (r.bottom - r.top).max(1);
    let edge = (h / 2).min(w / 2);
    let p = |x, y| POINT {
        x: r.left + x,
        y: r.top + y,
    };
    [
        p(edge, h / 2),
        p(w - edge - 1, h / 2),
        p(w / 2, h / 2),
        p(w / 4, h / 2),
        p(3 * w / 4, h / 2),
        p(w / 2, h / 4),
        p(w / 2, 3 * h / 4),
    ]
}

fn intervals_cover(span: (i32, i32), segments: &mut [(i32, i32)]) -> bool {
    let (start, end) = span;
    if start >= end || segments.is_empty() {
        return false;
    }
    segments.sort_unstable_by_key(|&(l, _)| l);
    let mut reached = start;
    for &(l, r) in segments.iter() {
        if l > reached {
            return false;
        }
        if r > reached {
            reached = r;
            if reached >= end {
                return true;
            }
        }
    }
    reached >= end
}

fn frame_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(hwnd, &mut r).ok()?;
        }
    }
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

fn translucent(hwnd: HWND, ex: u32) -> bool {
    if has(ex, WS_EX_TRANSPARENT | WS_EX_LAYERED) {
        return true;
    }
    if has(ex, WS_EX_LAYERED) {
        let mut key = COLORREF(0);
        let mut alpha = 255u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        if unsafe { GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags)) }
            .is_ok()
            && (flags.0 & LWA_ALPHA.0) != 0
            && alpha < 220
        {
            return true;
        }
    }
    false
}

pub fn covered(hwnd: HWND) -> bool {
    unsafe {
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return true;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() || r.right <= r.left || r.bottom <= r.top {
            return false;
        }
        let h = (r.bottom - r.top).max(1);
        let band_top = r.top + h / 4;
        let band_bottom = r.bottom - h / 4;
        let mut segments: Vec<(i32, i32)> = Vec::with_capacity(8);
        let mut cur = hwnd;
        // 从顶栏沿 Z 序向上遍历，跳过透明穿透叠层（如 RTSS/游戏浮层/桌面歌词）和隐身窗，
        // 用一维区间合并判断是否被上方一个或多个不透明窗口完全遮挡。
        for _ in 0..256 {
            let Ok(next) = GetWindow(cur, GW_HWNDPREV) else {
                break;
            };
            cur = next;
            if !IsWindowVisible(cur).as_bool() || IsIconic(cur).as_bool() {
                continue;
            }
            let ex = exstyle(cur);
            if translucent(cur, ex) || desktop(cur, ex) || cloaked(cur) {
                continue;
            }
            let Some(wr) = frame_rect(cur) else {
                continue;
            };
            if wr.top <= band_top
                && wr.bottom >= band_bottom
                && wr.right > r.left
                && wr.left < r.right
            {
                let seg = (wr.left.max(r.left), wr.right.min(r.right));
                if seg.0 == r.left && seg.1 == r.right {
                    return true;
                }
                segments.push(seg);
            }
        }
        intervals_cover((r.left, r.right), &mut segments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moves_only_if_z_order_drifted() {
        let app = HWND(101usize as _);
        use Layer::*;
        assert_eq!(anchor([Wallpaper, Bar, App(app)].into_iter()), None);
        assert_eq!(anchor([App(app), Bar].into_iter()), Some(app));
        assert_eq!(anchor([Bar, Wallpaper, App(app)].into_iter()), Some(app));
        assert_eq!(anchor([Wallpaper, Topmost].into_iter()), Some(HWND_TOP));
        assert_eq!(anchor([Wallpaper, Bar, Topmost].into_iter()), None);
    }
    #[test]
    fn normal_winui_is_not_wallpaper() {
        let class = "WinUIDesktopWin32WindowClass"
            .encode_utf16()
            .collect::<Vec<_>>();
        assert!(!decoration(&class, WS_EX_APPWINDOW.0));
        assert!(decoration(&class, WS_EX_TOOLWINDOW.0));
        assert!(decoration(&"WorkerW".encode_utf16().collect::<Vec<_>>(), 0));
    }
    #[test]
    fn probes_stay_on_the_selected_monitor() {
        for r in [
            RECT {
                left: -2560,
                right: 0,
                top: -130,
                bottom: -60,
            },
            RECT {
                left: 2,
                right: 3,
                top: 3,
                bottom: 4,
            },
        ] {
            for p in probes(r) {
                assert!((r.left..r.right).contains(&p.x));
                assert!((r.top..r.bottom).contains(&p.y));
            }
        }
    }
    #[test]
    fn interval_union_detects_single_tiled_and_gapped_occlusion() {
        assert!(intervals_cover((0, 1920), &mut [(0, 1920)]));
        assert!(intervals_cover(
            (-2560, 0),
            &mut [(-1280, 0), (-2560, -1200)]
        ));
        assert!(!intervals_cover((0, 1920), &mut [(0, 959), (960, 1920)]));
        assert!(!intervals_cover((0, 1920), &mut [(10, 1920)]));
        assert!(!intervals_cover((0, 1920), &mut []));
    }
}
