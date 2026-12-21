use std::sync::OnceLock;
use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND, POINT, SYSTEMTIME},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
        SystemInformation::GetSystemTime,
        Threading::GetCurrentProcessId,
        Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
            SystemTimeToTzSpecificLocalTimeEx,
        },
    },
    UI::WindowsAndMessaging::{GetCursorPos, GetWindowThreadProcessId, WindowFromPoint},
};

struct Zone {
    id: String,
    name: String,
    data: DYNAMIC_TIME_ZONE_INFORMATION,
}
fn all() -> &'static [Zone] {
    static ZONES: OnceLock<Vec<Zone>> = OnceLock::new();
    ZONES.get_or_init(|| {
        let string =
            |s: &[u16]| String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or_default());
        let mut zones = Vec::new();
        for i in 0..512 {
            let mut data = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if unsafe { EnumDynamicTimeZoneInformation(i, &mut data) } != 0 {
                break;
            }
            let id = string(&data.TimeZoneKeyName);
            if id.is_empty() {
                continue;
            }
            let name = string(&data.StandardName);
            zones.push(Zone { id, name, data });
        }
        zones.sort_by_key(|z| -z.data.Bias);
        zones
    })
}
pub fn zones() -> Vec<(String, String)> {
    all()
        .iter()
        .map(|z| {
            let offset = -z.data.Bias;
            let label = format!(
                "(UTC{}{:02}:{:02}) {}",
                if offset < 0 { "−" } else { "+" },
                offset.abs() / 60,
                offset.abs() % 60,
                z.name
            );
            (z.id.clone(), label)
        })
        .collect()
}
fn convert(id: &str, utc: SYSTEMTIME) -> Option<(&'static str, SYSTEMTIME)> {
    let z = all().iter().find(|z| z.id.eq_ignore_ascii_case(id))?;
    let mut local = SYSTEMTIME::default();
    unsafe {
        SystemTimeToTzSpecificLocalTimeEx(Some(&z.data), &utc, &mut local).ok()?;
    }
    Some((&z.name, local))
}
pub(super) fn secondary(id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    let (name, local) = convert(id, unsafe { GetSystemTime() })?;
    Some(format!(
        "{}   {}/{}   {:02}:{:02}",
        name, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}

pub(super) fn copy_time(mut hwnd: HWND, local: SYSTEMTIME) -> bool {
    let text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    );
    let units = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        if hwnd.is_invalid() {
            let mut p = POINT::default();
            if GetCursorPos(&mut p).is_err() {
                return false;
            }
            hwnd = WindowFromPoint(p);
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != GetCurrentProcessId() {
            return false;
        }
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
        let copied = if OpenClipboard(Some(hwnd)).is_ok() {
            let ok = EmptyClipboard().is_ok()
                && SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).is_ok();
            let _ = CloseClipboard();
            ok
        } else {
            false
        };
        // SetClipboardData 成功后内存所有权属于系统。
        if !copied {
            let _ = GlobalFree(Some(memory));
        }
        copied
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_zones_preserve_seasonal_rules() {
        let utc = |m| SYSTEMTIME {
            wYear: 2026,
            wMonth: m,
            wDay: 15,
            wHour: 12,
            ..Default::default()
        };
        assert!(zones().iter().any(|(id, _)| id == "China Standard Time"));
        assert_eq!(convert("China Standard Time", utc(1)).unwrap().1.wHour, 20);
        assert_eq!(convert("Pacific Standard Time", utc(1)).unwrap().1.wHour, 4);
        assert_eq!(convert("Pacific Standard Time", utc(7)).unwrap().1.wHour, 5);
        assert!(convert("Invalid ID", utc(1)).is_none());
    }
}
