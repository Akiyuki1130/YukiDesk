use std::sync::OnceLock;
use windows::Win32::{
    Foundation::{FILETIME, HWND, POINT, SYSTEMTIME},
    System::{
        SystemInformation::GetSystemTime,
        Threading::GetCurrentProcessId,
        Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, SystemTimeToFileTime,
            SystemTimeToTzSpecificLocalTimeEx,
        },
    },
    UI::WindowsAndMessaging::{GetCursorPos, GetWindowThreadProcessId, WindowFromPoint},
};

struct Zone {
    id: String,
    name: String,
    daylight: String,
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
            let daylight = string(&data.DaylightName);
            zones.push(Zone {
                id,
                name,
                daylight,
                data,
            });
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
fn ticks(st: &SYSTEMTIME) -> Option<i64> {
    let mut ft = FILETIME::default();
    unsafe { SystemTimeToFileTime(st, &mut ft).ok()? };
    Some((((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64) as i64)
}
fn convert(id: &str, utc: SYSTEMTIME) -> Option<(&'static str, SYSTEMTIME)> {
    let z = all().iter().find(|z| z.id.eq_ignore_ascii_case(id))?;
    let mut local = SYSTEMTIME::default();
    unsafe {
        SystemTimeToTzSpecificLocalTimeEx(Some(&z.data), &utc, &mut local).ok()?;
    }
    let is_dst = ticks(&utc)
        .zip(ticks(&local))
        .is_some_and(|(u, l)| (l - u) / 600_000_000 != -i64::from(z.data.Bias));
    let label = if is_dst && !z.daylight.is_empty() {
        &z.daylight
    } else {
        &z.name
    };
    Some((label, local))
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
    }
    crate::os::copy_text(hwnd, &text)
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
        let (winter_name, winter) = convert("Pacific Standard Time", utc(1)).unwrap();
        let (summer_name, summer) = convert("Pacific Standard Time", utc(7)).unwrap();
        assert_eq!(winter.wHour, 4);
        assert_eq!(summer.wHour, 5);
        assert_ne!(winter_name, summer_name);
        assert!(convert("Invalid ID", utc(1)).is_none());
    }
}
