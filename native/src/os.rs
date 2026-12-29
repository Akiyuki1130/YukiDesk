use crate::config::Pref;
use serde_json::Value;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicI8, AtomicI32, Ordering},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::*,
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_UNICODETEXT,
            Power::*,
            Registry::*,
            Threading::*,
        },
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};
pub const TRAY: u32 = WM_APP + 1;
pub const SPACE: u32 = WM_APP + 2;
pub const PC: &str = "shell:MyComputerFolder";
pub fn cursor() -> POINT {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        p
    }
}
pub fn bounds(hwnd: HWND) -> RECT {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        r
    }
}
pub fn contains(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.y >= r.top && p.x < r.right && p.y < r.bottom
}
pub fn confirm(hwnd: HWND, text: &str) -> bool {
    if !hwnd.is_invalid()
        && let Some(ans) = crate::dialog::show(hwnd, "YukiDesk 确认", text, true)
    {
        return ans;
    }
    unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(text),
            w!("YukiDesk"),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
    }
}
pub fn notice(hwnd: HWND, text: &str) {
    if !hwnd.is_invalid()
        && crate::dialog::show(hwnd, "YukiDesk 提示", text, false).is_some()
    {
        return;
    }
    unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(text),
            w!("YukiDesk"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
pub fn open(target: &str) {
    unsafe {
        if target.is_empty() {
            return;
        }
        let result = ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(target),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if result.0 as isize <= 32 {
            notice(
                HWND::default(),
                "Windows 无法打开此项目。请检查路径和默认应用。",
            )
        }
    }
}
pub fn supported(t: &str) -> bool {
    Path::new(t).is_absolute()
        || t.starts_with("https://")
        || t.starts_with("http://")
        || t.starts_with("ms-settings:")
        || t.starts_with("shell:")
}
pub fn select(hwnd: HWND, folder: bool, save: bool) -> Option<PathBuf> {
    select_with_name(hwnd, folder, save, "YukiDesk-layout.json")
}
pub fn select_with_name(
    hwnd: HWND,
    folder: bool,
    save: bool,
    default_name: &str,
) -> Option<PathBuf> {
    unsafe {
        let dlg: IFileDialog = CoCreateInstance(
            if save {
                &FileSaveDialog
            } else {
                &FileOpenDialog
            },
            None,
            CLSCTX_INPROC_SERVER,
        )
        .ok()?;
        let opts = dlg.GetOptions().ok()?
            | FOS_FORCEFILESYSTEM
            | FOS_NOCHANGEDIR
            | if folder {
                FOS_PICKFOLDERS
            } else if save {
                FOS_OVERWRITEPROMPT
            } else {
                FOS_FILEMUSTEXIST
            };
        dlg.SetOptions(opts).ok()?;
        if save {
            dlg.SetDefaultExtension(w!("json")).ok()?;
            let name_h = windows::core::HSTRING::from(default_name);
            dlg.SetFileName(&name_h).ok()?;
        }
        dlg.Show(Some(hwnd)).ok()?;
        let name = dlg
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let value = PathBuf::from(name.to_string().unwrap_or_default());
        CoTaskMemFree(Some(name.0.cast()));
        value.is_absolute().then_some(value)
    }
}
fn wide(s: &str, out: &mut [u16]) {
    let len = out.len() - 1;
    for (i, t) in s.encode_utf16().take(len).enumerate() {
        out[i] = t;
    }
}
pub fn tray(hwnd: HWND, icon: HICON, op: NOTIFY_ICON_MESSAGE, note: &str) {
    unsafe {
        let mut n = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            hIcon: icon,
            uCallbackMessage: TRAY,
            ..Default::default()
        };
        wide(
            concat!("YukiDesk ", env!("CARGO_PKG_VERSION")),
            &mut n.szTip,
        );
        if !note.is_empty() {
            n.uFlags |= NIF_INFO;
            wide("YukiDesk", &mut n.szInfoTitle);
            wide(note, &mut n.szInfo);
        }
        let _ = Shell_NotifyIconW(op, &n);
    }
}
static DARK_CACHE: AtomicI8 = AtomicI8::new(-1);
static ACCENT_CACHE: AtomicI32 = AtomicI32::new(-1);
static MONITORS_CACHE: LazyLock<Mutex<Option<Vec<(String, RECT)>>>> =
    LazyLock::new(|| Mutex::new(None));

pub const AUMID: &str = "Akiyuki1130.YukiDesk";

pub fn invalidate_theme_cache() {
    DARK_CACHE.store(-1, Ordering::Relaxed);
    ACCENT_CACHE.store(-1, Ordering::Relaxed);
}
pub fn invalidate_monitors_cache() {
    if let Ok(mut guard) = MONITORS_CACHE.lock() {
        *guard = None;
    }
}

/// 获取目标屏幕区域所在显示器的物理 DPI 倍率（解决隐藏窗口 `GetDpiForWindow` 错拿主屏 DPI）。
pub fn dpi_for_rect(rect: RECT) -> f32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let center = POINT {
        x: (rect.left + rect.right) / 2,
        y: (rect.top + rect.bottom) / 2,
    };
    unsafe {
        let mon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx >= 96 {
            return dx as f32 / 96.;
        }
    }
    1.
}

/// 微秒级查询当前是否使用电池供电（解耦 AppScenes 与顶栏电池胶囊开关）。
pub fn on_battery_power() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).is_ok() && s.ACLineStatus == 0 }
}

/// 注册当前用户 AppUserModelId（保障安装版与绿色便携版均能稳定弹出 Win10/11 现代 Toast）。
pub fn ensure_aumid_registered() {
    let key = HSTRING::from(format!(r"Software\Classes\AppUserModelId\{AUMID}"));
    let display: Vec<u16> = "YukiDesk\0".encode_utf16().collect();
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            w!("DisplayName"),
            REG_SZ.0,
            Some(display.as_ptr().cast()),
            (display.len() * 2) as u32,
        );
    }
}
pub fn copy_text(hwnd: HWND, text: &str) -> bool {
    let units = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, size_of_val(&*units)) else {
            return false;
        };
        let ptr = GlobalLock(memory).cast::<u16>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(memory));
            return false;
        }
        ptr.copy_from_nonoverlapping(units.as_ptr(), units.len());
        let _ = GlobalUnlock(memory);
        let owner = (!hwnd.is_invalid()).then_some(hwnd);
        let mut copied = false;
        for attempt in 0..4 {
            if OpenClipboard(owner).is_ok() {
                copied = EmptyClipboard().is_ok()
                    && SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).is_ok();
                let _ = CloseClipboard();
                break;
            }
            if attempt < 3 {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if !copied {
            let _ = GlobalFree(Some(memory));
        }
        copied
    }
}
pub fn dark(mode: i32) -> bool {
    if mode != 0 {
        return mode == 2;
    }
    let cached = DARK_CACHE.load(Ordering::Relaxed);
    if cached >= 0 {
        return cached == 1;
    }
    unsafe {
        let mut val = 0u32;
        let mut size = 4;
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut val).cast()),
            Some(&mut size),
        );
        let is_dark = val == 0;
        DARK_CACHE.store(i8::from(is_dark), Ordering::Relaxed);
        is_dark
    }
}
pub fn autostart_enabled() -> bool {
    let mut bytes = 0;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            w!("YukiDesk"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        ) == ERROR_SUCCESS
            && bytes > 2
    }
}
pub fn autostart(enabled: bool) -> bool {
    unsafe {
        let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = w!("YukiDesk");
        if enabled {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let path: Vec<u16> = format!("\"{}\"\0", exe.display()).encode_utf16().collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                REG_SZ.0,
                Some(path.as_ptr().cast()),
                (path.len() * 2) as u32,
            ) == ERROR_SUCCESS
        } else {
            matches!(
                RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name),
                ERROR_SUCCESS | ERROR_FILE_NOT_FOUND
            )
        }
    }
}
fn query_monitors() -> Vec<(String, RECT)> {
    unsafe {
        unsafe extern "system" fn collect(
            m: HMONITOR,
            _: HDC,
            _: *mut RECT,
            l: LPARAM,
        ) -> windows_core::BOOL {
            unsafe {
                let mut info = MONITORINFOEXW::default();
                info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                // 传入整个 MONITORINFOEXW 起始指针，避免通过窄字段引用越界写入 szDevice 触发 Provenance UB。
                if GetMonitorInfoW(m, (&raw mut info).cast::<MONITORINFO>()).as_bool() {
                    let list = &mut *(l.0 as *mut Vec<(String, RECT)>);
                    let name = String::from_utf16_lossy(&info.szDevice)
                        .trim_end_matches('\0')
                        .to_owned();
                    list.push((name, info.monitorInfo.rcMonitor));
                }
                true.into()
            }
        }
        let mut list: Vec<(String, RECT)> = vec![];
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM((&raw mut list) as isize));
        list
    }
}
pub fn monitors() -> Vec<(String, RECT)> {
    if let Ok(mut cache) = MONITORS_CACHE.lock() {
        return cache.get_or_insert_with(query_monitors).clone();
    }
    query_monitors()
}
pub fn primary() -> RECT {
    unsafe {
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    }
}
pub fn reveal_screen(s: &Value) -> RECT {
    let p = cursor();
    if s.yes("RevealOnPointerScreen") || !s.str("RevealDisplayName").is_empty() {
        for (name, rect) in monitors() {
            if if s.yes("RevealOnPointerScreen") {
                contains(rect, p)
            } else {
                name == s.str("RevealDisplayName")
            } {
                return rect;
            }
        }
    }
    primary()
}
pub fn reserve(hwnd: HWND, active: &mut bool, height: i32) {
    reserve_on(hwnd, primary(), active, height);
}

pub fn reserve_on(hwnd: HWND, screen: RECT, active: &mut bool, height: i32) {
    unsafe {
        let mut info = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as _,
            hWnd: hwnd,
            uCallbackMessage: SPACE,
            uEdge: ABE_TOP,
            rc: screen,
            ..Default::default()
        };
        if height == 0 {
            if *active {
                SHAppBarMessage(ABM_REMOVE, &mut info);
                *active = false;
            }
            return;
        }
        if !*active {
            *active = SHAppBarMessage(ABM_NEW, &mut info) != 0
        }
        if *active {
            info.rc.bottom = info.rc.top + height;
            SHAppBarMessage(ABM_QUERYPOS, &mut info);
            info.rc.bottom = info.rc.top + height;
            SHAppBarMessage(ABM_SETPOS, &mut info);
        }
    }
}

/// 获取前台窗口的详细信息：(进程名小写, 窗口标题, 是否全屏覆盖当前显示器)。
pub fn foreground_info() -> (String, String, bool) {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return (String::new(), String::new(), false);
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut proc_name = String::new();
        if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut data = [0u16; 1024];
            let mut n = data.len() as u32;
            if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(data.as_mut_ptr()), &mut n)
                .is_ok()
            {
                proc_name = String::from_utf16_lossy(&data[..n as usize])
                    .rsplit('\\')
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
            }
            let _ = CloseHandle(p);
        }
        let mut title_buf = [0u16; 256];
        let tlen = GetWindowTextW(hwnd, &mut title_buf).clamp(0, title_buf.len() as i32) as usize;
        let title = String::from_utf16_lossy(&title_buf[..tlen]);
        let mut win_rect = bounds(hwnd);
        let mut ext_rect = RECT::default();
        if windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut ext_rect).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            win_rect = ext_rect;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        // 带常规标题栏+可调边框的最大化窗口在无任务栏副屏或自动隐藏任务栏模式下不是全屏应用。
        let framed_maximized = (style & WS_MAXIMIZE.0) != 0
            && (style & WS_CAPTION.0) == WS_CAPTION.0
            && (style & WS_THICKFRAME.0) != 0;
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let fullscreen = !framed_maximized
            && GetMonitorInfoW(mon, &mut mi).as_bool()
            && win_rect.left <= mi.rcMonitor.left + 2
            && win_rect.top <= mi.rcMonitor.top + 2
            && win_rect.right >= mi.rcMonitor.right - 2
            && win_rect.bottom >= mi.rcMonitor.bottom - 2
            && !matches!(proc_name.as_str(), "explorer.exe" | "shellexperiencehost.exe");
        (proc_name, title, fullscreen)
    }
}

/// 发送现代 Windows 10/11 原生 Toast 通知（统一 AUMID，建议经 `toast_notify_async` 异步触发）。
pub fn toast_notify(title: &str, body: &str) -> bool {
    use windows::{
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
        core::HSTRING,
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let xml_str = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        esc(title),
        esc(body)
    );
    let Ok(doc) = XmlDocument::new() else {
        return false;
    };
    if doc.LoadXml(&HSTRING::from(&xml_str)).is_err() {
        return false;
    }
    let Ok(toast) = ToastNotification::CreateToastNotification(&doc) else {
        return false;
    };
    let Ok(notifier) =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
    else {
        return false;
    };
    notifier.Show(&toast).is_ok()
}

/// 异步后台发送 WinRT Toast（正确初始化 MTA 公寓），失败时自动降级回托盘气泡，永不阻塞主 UI 线程。
pub fn toast_notify_async(
    hwnd: HWND,
    icon: HICON,
    title: impl Into<String>,
    body: impl Into<String>,
) {
    let title = title.into();
    let body = body.into();
    let hwnd_raw = hwnd.0 as isize;
    let icon_raw = icon.0 as isize;
    let _ = std::thread::Builder::new()
        .name("YukiDesk Toast".into())
        .spawn(move || {
            let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let sent = toast_notify(&title, &body);
            if init {
                unsafe { CoUninitialize() };
            }
            if !sent && hwnd_raw != 0 {
                let target = HWND(hwnd_raw as _);
                if unsafe { IsWindow(Some(target)).as_bool() } {
                    tray(target, HICON(icon_raw as _), NIM_MODIFY, &body);
                }
            }
        });
}
pub fn vk(key: i32) -> u32 {
    match key {
        34..=43 => (key - 34 + 48) as _,
        44..=69 => (key - 44 + 65) as _,
        90..=113 => (key - 90 + 112) as _,
        18 => 32,
        2 => 8,
        3 => 9,
        6 => 13,
        13 => 27,
        _ => 89,
    }
}
pub fn hotkeys(hwnd: HWND, s: &Value, enabled: bool) -> bool {
    unsafe {
        for id in [9, 10, 11, 12, 20, 21, 22] {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
        if !enabled {
            return true;
        }
        let mut ok = true;
        if s.yes("RevealWithHotkey") {
            ok = RegisterHotKey(
                Some(hwnd),
                9,
                HOT_KEY_MODIFIERS(s.num("RevealHotkeyModifiers") as u32 & 15) | MOD_NOREPEAT,
                vk(s.num("RevealHotkeyKey")),
            )
            .is_ok();
        }
        for (i, item) in s.items("FolderShortcuts").iter().take(3).enumerate() {
            if item.as_str().is_some_and(|s| !s.is_empty()) {
                ok &= RegisterHotKey(
                    Some(hwnd),
                    10 + i as i32,
                    MOD_ALT | MOD_CONTROL | MOD_NOREPEAT,
                    49 + i as u32,
                )
                .is_ok();
            }
        }
        // ID 20：Spotlight (Alt+Space)；ID 21：剪贴板历史 (Alt+V)；ID 22：全局闭麦 (Ctrl+Shift+M)。
        if s.yes("SpotlightEnabled") {
            ok &= RegisterHotKey(Some(hwnd), 20, MOD_ALT | MOD_NOREPEAT, 0x20).is_ok();
        }
        if s.yes("ClipboardHistoryEnabled") {
            ok &= RegisterHotKey(Some(hwnd), 21, MOD_ALT | MOD_NOREPEAT, 0x56).is_ok();
        }
        if s["MicMuteHotkeyEnabled"] != false {
            ok &= RegisterHotKey(
                Some(hwnd),
                22,
                MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                0x4D,
            )
            .is_ok();
        }
        ok
    }
}
pub fn hotkey_available(hwnd: HWND, modifiers: u32, key: i32) -> bool {
    const TEST_ID: i32 = 14;
    unsafe {
        if RegisterHotKey(
            Some(hwnd),
            TEST_ID,
            HOT_KEY_MODIFIERS(modifiers & 15) | MOD_NOREPEAT,
            vk(key),
        )
        .is_err()
        {
            return false;
        }
        let _ = UnregisterHotKey(Some(hwnd), TEST_ID);
    }
    true
}
const POWER_SAVER_GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0xa1841308_3541_4fab_bc81_f71556f20b4a);
const POWER_BALANCED_GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
const POWER_HIGH_PERF_GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);

/// 一键切换 Windows 电源计划（0=节能 / 1=平衡 / 2=高性能）。
pub fn set_power_scheme(mode: usize) -> bool {
    use windows::Win32::System::Power::PowerSetActiveScheme;
    let guid = match mode {
        0 => POWER_SAVER_GUID,
        2 => POWER_HIGH_PERF_GUID,
        _ => POWER_BALANCED_GUID,
    };
    unsafe { PowerSetActiveScheme(None, Some(&guid)) == ERROR_SUCCESS }
}

/// 查询当前激活的 Windows 电源计划索引（0=节能 / 1=平衡 / 2=高性能）。
pub fn active_power_scheme() -> Option<usize> {
    use windows::Win32::System::Power::PowerGetActiveScheme;
    let mut ptr: *mut windows::core::GUID = std::ptr::null_mut();
    unsafe {
        if PowerGetActiveScheme(None, &mut ptr) != ERROR_SUCCESS || ptr.is_null() {
            return None;
        }
        let g = *ptr;
        let _ = LocalFree(Some(HLOCAL(ptr.cast())));
        if g == POWER_SAVER_GUID {
            Some(0)
        } else if g == POWER_BALANCED_GUID {
            Some(1)
        } else if g == POWER_HIGH_PERF_GUID {
            Some(2)
        } else {
            None
        }
    }
}

pub fn awake(on: bool) -> bool {
    unsafe {
        SetThreadExecutionState(if on {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        })
        .0 != 0
    }
}
pub fn power(hwnd: HWND, index: usize) {
    unsafe {
        if index < 3
            && !confirm(
                hwnd,
                [
                    "确定关闭电脑？请先保存工作。",
                    "确定重新启动？请先保存工作。",
                    "确定让电脑睡眠？",
                ][index],
            )
        {
            return;
        }
        let ok = match index {
            0 | 1 => system_exe("shutdown.exe").is_some_and(|exe| {
                std::process::Command::new(exe)
                    .args([if index == 0 { "/s" } else { "/r" }, "/t", "0"])
                    .creation_flags(CREATE_NO_WINDOW.0)
                    .spawn()
                    .is_ok()
            }),
            2 => SetSuspendState(false, false, false),
            3 => windows::Win32::System::Shutdown::LockWorkStation().is_ok(),
            4 => {
                SendMessageW(
                    hwnd,
                    WM_SYSCOMMAND,
                    Some(WPARAM(SC_MONITORPOWER as usize)),
                    Some(LPARAM(2)),
                );
                true
            }
            _ => false,
        };
        if !ok {
            notice(hwnd, "Windows 未能完成此操作。")
        }
    }
}
fn system_exe(name: &str) -> Option<PathBuf> {
    let mut buf = [0u16; 512];
    let n =
        unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) }
            as usize;
    if !(1..=buf.len()).contains(&n) {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])).join(name))
}

/// 读取当前处于活跃连接态的主要网络适配器友好名称（4 字节对齐缓冲 + 严格行边界校验）。
pub fn active_nic_name() -> Option<String> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    let mut len = 16384u32;
    let mut buf = vec![0u32; (len as usize).div_ceil(4)];
    let ret = unsafe { GetIfTable(Some(buf.as_mut_ptr().cast()), &mut len, false) };
    if ret == ERROR_INSUFFICIENT_BUFFER.0 {
        buf.resize((len as usize).div_ceil(4).max(1), 0);
        if unsafe { GetIfTable(Some(buf.as_mut_ptr().cast()), &mut len, false) } != 0 {
            return None;
        }
    } else if ret != 0 {
        return None;
    }
    let buf_bytes = buf.len() * size_of::<u32>();
    let header_bytes = std::mem::offset_of!(MIB_IFTABLE, table);
    if buf_bytes < header_bytes {
        return None;
    }
    // 直接从大缓冲区首指针读 dwNumEntries 并偏移构造 MIB_IFROW 切片，避免窄类型 &MIB_IFTABLE Provenance UB。
    let num_entries = buf[0] as usize;
    let max_rows = (buf_bytes - header_bytes) / size_of::<MIB_IFROW>();
    let count = num_entries.min(max_rows);
    let rows_ptr = unsafe { buf.as_ptr().cast::<u8>().add(header_bytes).cast::<MIB_IFROW>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, count) };
    let mut best: Option<(u8, u64, String)> = None;
    for row in rows {
        if row.dwOperStatus != IF_OPER_STATUS_OPERATIONAL
            && row.dwOperStatus != IF_OPER_STATUS_CONNECTED
        {
            continue;
        }
        // 优先 Wi-Fi (71) 和 以太网 (6)，跳过回环 (24)
        let prio = match row.dwType {
            71 | 6 => 2,
            24 => 0,
            _ => 1,
        };
        if prio == 0 {
            continue;
        }
        let dlen = (row.dwDescrLen as usize).min(row.bDescr.len());
        let raw = &row.bDescr[..dlen];
        let trimmed = raw.split(|&b| b == 0).next().unwrap_or(raw);
        let name = String::from_utf8_lossy(trimmed).trim().to_owned();
        if name.is_empty() {
            continue;
        }
        let traffic = u64::from(row.dwInOctets) + u64::from(row.dwOutOctets);
        if best
            .as_ref()
            .is_none_or(|(p, t, _)| prio > *p || (prio == *p && traffic > *t))
        {
            best = Some((prio, traffic, name));
        }
    }
    best.map(|(_, _, name)| name)
}

/// 读取 Windows 系统强调色（DWM AccentColor，返回 0xRRGGBB；带原子缓存，主题变更时失效）。
pub fn system_accent_color() -> Option<u32> {
    let cached = ACCENT_CACHE.load(Ordering::Relaxed);
    if cached >= 0 {
        return Some(cached as u32);
    }
    if cached == -2 {
        return None;
    }
    let mut val = 0u32;
    let mut size = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut val).cast()),
            Some(&mut size),
        ) == ERROR_SUCCESS
    };
    if !ok {
        ACCENT_CACHE.store(-2, Ordering::Relaxed);
        return None;
    }
    // DWM AccentColor 内存序为 ABGR，转为 0xRRGGBB
    let r = val & 0xff;
    let g = (val >> 8) & 0xff;
    let b = (val >> 16) & 0xff;
    let rgb = (r << 16) | (g << 8) | b;
    ACCENT_CACHE.store(rgb as i32, Ordering::Relaxed);
    Some(rgb)
}
