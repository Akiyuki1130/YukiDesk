use crate::config::Pref;
use serde_json::Value;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Com::*, Power::*, Registry::*, Threading::*},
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
            dlg.SetFileName(w!("YukiDesk-layout.json")).ok()?;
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
pub fn menu(hwnd: HWND, items: &[&str]) -> usize {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        for (i, title) in items.iter().enumerate() {
            let _ = AppendMenuW(
                m,
                if title.is_empty() {
                    MF_SEPARATOR
                } else {
                    MF_STRING
                },
                i + 1,
                &HSTRING::from(*title),
            );
        }
        let p = cursor();
        let _ = SetForegroundWindow(hwnd);
        let i = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            p.x,
            p.y,
            None,
            hwnd,
            None,
        )
        .0;
        let _ = DestroyMenu(m);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        i as usize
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
        wide("YukiDesk  3.0.0", &mut n.szTip);
        if !note.is_empty() {
            n.uFlags |= NIF_INFO;
            wide("YukiDesk", &mut n.szInfoTitle);
            wide(note, &mut n.szInfo);
        }
        let _ = Shell_NotifyIconW(op, &n);
    }
}
pub fn dark(mode: i32) -> bool {
    unsafe {
        if mode != 0 {
            return mode == 2;
        }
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
        val == 0
    }
}
pub fn autostart(enabled: bool) -> bool {
    unsafe {
        let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = w!("YukiDesk.Native");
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
pub fn foreground() -> String {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut data = [0u16; 1024];
        let mut n = data.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(data.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        if r.is_err() {
            return String::new();
        }
        String::from_utf16_lossy(&data[..n as usize])
            .rsplit('\\')
            .next()
            .unwrap_or("")
            .to_lowercase()
    }
}
pub fn monitors() -> Vec<(String, RECT)> {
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
                if GetMonitorInfoW(m, &mut info.monitorInfo).as_bool() {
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
    unsafe {
        let mut info = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as _,
            hWnd: hwnd,
            uCallbackMessage: SPACE,
            uEdge: ABE_TOP,
            rc: primary(),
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
            info.rc.bottom = height;
            SHAppBarMessage(ABM_QUERYPOS, &mut info);
            info.rc.bottom = info.rc.top + height;
            SHAppBarMessage(ABM_SETPOS, &mut info);
        }
    }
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
        for id in 9..=12 {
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
        ok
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
            0 | 1 => std::process::Command::new(system_exe("shutdown.exe"))
                .args([if index == 0 { "/s" } else { "/r" }, "/t", "0"])
                .creation_flags(CREATE_NO_WINDOW.0)
                .spawn()
                .is_ok(),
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
fn system_exe(name: &str) -> PathBuf {
    let mut buf = [0u16; 512];
    let n =
        unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) }
            as usize;
    PathBuf::from(String::from_utf16_lossy(&buf[..n])).join(name)
}
