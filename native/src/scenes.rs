//! AppScenes 2.0 智能情境引擎：
//! 使用 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_NAMECHANGE)` 零延迟事件驱动，
//! 支持进程名、窗口标题关键字、全屏态、电池态匹配，并支持按情境切换预设或自动隐藏顶栏（`HideBar`）。
use crate::config::Pref;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, PostMessageW,
            WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        },
    },
};

static HOOK_WAKE_HWND: AtomicIsize = AtomicIsize::new(0);
static PENDING_SCENE_WAKE: AtomicBool = AtomicBool::new(false);

/// 主线程处理完一次 `WM_WAKE(1)` 时清除合并标志。
pub fn ack_wake() {
    PENDING_SCENE_WAKE.store(false, Ordering::Release);
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_invalid() {
        return;
    }
    // 严格过滤后台窗口标题刷屏：仅当前台窗口本身的顶层标题变化才触发情境重算。
    if event == EVENT_OBJECT_NAMECHANGE {
        if id_object != 0 || hwnd != unsafe { GetForegroundWindow() } {
            return;
        }
    }
    let target = HOOK_WAKE_HWND.load(Ordering::Relaxed);
    if target != 0
        && PENDING_SCENE_WAKE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    {
        let posted = unsafe {
            PostMessageW(
                Some(HWND(target as _)),
                crate::WM_WAKE,
                WPARAM(1),
                LPARAM(0),
            )
            .is_ok()
        };
        if !posted {
            PENDING_SCENE_WAKE.store(false, Ordering::Release);
        }
    }
}

pub struct ForegroundHook {
    hooks: [HWINEVENTHOOK; 2],
    watch_title: bool,
}

impl ForegroundHook {
    /// 按需装卸：仅在存在规则或排除名单时启用；仅在规则含 `TitleContains` 时挂标题监听。
    pub fn sync(slot: &mut Option<Self>, wake_hwnd: HWND, s: &Value) {
        let rules = s.items("AppScenes");
        let need_any = !rules.is_empty() || !s.items("EdgeExcludedApps").is_empty();
        if !need_any {
            *slot = None;
            return;
        }
        let need_title = rules.iter().any(|r| !r.str("TitleContains").trim().is_empty());
        if slot.as_ref().is_some_and(|h| h.watch_title == need_title) {
            return;
        }
        // 必须先显式卸载旧实例，避免旧 Drop 在新 install 写入 HOOK_WAKE_HWND 后将其抹零。
        *slot = None;
        PENDING_SCENE_WAKE.store(false, Ordering::Release);
        *slot = Self::install(wake_hwnd, need_title);
    }

    pub fn install(wake_hwnd: HWND, watch_title: bool) -> Option<Self> {
        HOOK_WAKE_HWND.store(wake_hwnd.0 as isize, Ordering::Relaxed);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let h1 = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                flags,
            )
        };
        if h1.is_invalid() {
            HOOK_WAKE_HWND.store(0, Ordering::Relaxed);
            return None;
        }
        let h2 = if watch_title {
            let h = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_NAMECHANGE,
                    EVENT_OBJECT_NAMECHANGE,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                )
            };
            if h.is_invalid() {
                unsafe {
                    let _ = UnhookWinEvent(h1);
                }
                HOOK_WAKE_HWND.store(0, Ordering::Relaxed);
                return None;
            }
            h
        } else {
            HWINEVENTHOOK::default()
        };
        Some(Self {
            hooks: [h1, h2],
            watch_title,
        })
    }
}

impl Drop for ForegroundHook {
    fn drop(&mut self) {
        HOOK_WAKE_HWND.store(0, Ordering::Relaxed);
        for h in self.hooks {
            if !h.is_invalid() {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneMatch {
    pub preset: String,
    pub hide_bar: bool,
}

/// 按 AppScenes 2.0 规则表匹配当前前台窗口情境（兼容 3.x 旧格式 `{"Program","Preset"}`）。
pub fn match_scene(
    s: &Value,
    proc_name: &str,
    title: &str,
    fullscreen: bool,
    on_battery: bool,
) -> SceneMatch {
    let mut title_lower: Option<String> = None;
    for rule in s.items("AppScenes") {
        let prog = rule.str("Program").trim();
        if !prog.is_empty() && !prog.eq_ignore_ascii_case(proc_name) {
            continue;
        }
        let title_kw = rule.str("TitleContains").trim();
        if !title_kw.is_empty() {
            let tl = title_lower.get_or_insert_with(|| title.to_lowercase());
            if !tl.contains(&title_kw.to_lowercase()) {
                continue;
            }
        }
        if rule.yes("OnlyFullscreen") && !fullscreen {
            continue;
        }
        if rule.yes("OnlyOnBattery") && !on_battery {
            continue;
        }
        return SceneMatch {
            preset: rule.str("Preset").to_owned(),
            hide_bar: rule.yes("HideBar"),
        };
    }
    SceneMatch::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_process_title_fullscreen_and_hide_bar() {
        let cfg = json!({
            "AppScenes": [
                {"Program": "code.exe", "TitleContains": "YukiDesk", "Preset": "开发"},
                {"Program": "", "OnlyFullscreen": true, "HideBar": true}
            ]
        });
        let m1 = match_scene(&cfg, "code.exe", "main.rs - YukiDesk - VS Code", false, false);
        assert_eq!(m1.preset, "开发");
        assert!(!m1.hide_bar);
        let m2 = match_scene(&cfg, "game.exe", "Game", true, false);
        assert!(m2.hide_bar);
        let m3 = match_scene(&cfg, "notepad.exe", "Notes", false, false);
        assert_eq!(m3, SceneMatch::default());
    }
}
