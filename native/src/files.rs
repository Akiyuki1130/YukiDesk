//! 小文件夹和回收站。文件操作统一交给 Windows Shell，尤其不自行删除拖放源文件。

use serde_json::{Value, json};
use std::os::windows::fs::MetadataExt;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::{collections::HashSet, fs, path::Path};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT, WAIT_OBJECT_0, WPARAM},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    },
    System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};
use windows::core::HSTRING;

mod drop_target;
pub use drop_target::DropTarget;
mod panel;
pub mod quicklook;
mod shell;
pub use panel::Panel;
pub use shell::Preloader;
pub(super) const PRELOAD_SCAN: usize = 96;

pub const BIN: &str = "shell:::{645FF040-5081-101B-9F08-00AA002F954E}";
pub const SHELF_URI: &str = "yukidesk://shelf";
pub const WM_DRAG: u32 = WM_APP + 120;
pub const WM_CHANGED: u32 = WM_APP + 121;

/// 事件驱动的根目录监听器：取代每 3 秒派生 OS 线程轮询 StorageRoot。
/// 同步校验目录监听句柄并维护存活状态，避免目录暂不可用或通知失效后沦为僵尸对象阻断兜底刷新。
pub struct RootWatcher {
    stop: isize,
    alive: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl RootWatcher {
    pub fn start(root: &str, hwnd: HWND) -> Option<Self> {
        if root.is_empty() || hwnd.is_invalid() {
            return None;
        }
        let dir_h = unsafe {
            FindFirstChangeNotificationW(
                &HSTRING::from(root),
                false,
                FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_ATTRIBUTES,
            )
            .ok()?
        };
        if dir_h == INVALID_HANDLE_VALUE || dir_h.is_invalid() {
            return None;
        }
        let stop = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(h) => h,
            Err(_) => {
                unsafe {
                    let _ = FindCloseChangeNotification(dir_h);
                }
                return None;
            }
        };
        let stop_raw = stop.0 as isize;
        let dir_raw = dir_h.0 as isize;
        let hwnd_raw = hwnd.0 as isize;
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = alive.clone();
        let thread = std::thread::Builder::new()
            .name("YukiDesk.RootWatch".into())
            .spawn(move || unsafe {
                struct AliveGuard(Arc<AtomicBool>, HANDLE);
                impl Drop for AliveGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                        unsafe {
                            let _ = FindCloseChangeNotification(self.1);
                        }
                    }
                }
                let stop_h = HANDLE(stop_raw as *mut _);
                let dir_h = HANDLE(dir_raw as *mut _);
                let _guard = AliveGuard(alive_worker, dir_h);
                let handles = [stop_h, dir_h];
                loop {
                    let wait = WaitForMultipleObjects(&handles, false, INFINITE);
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    if wait.0 == WAIT_OBJECT_0.0 + 1 {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut _)),
                            WM_CHANGED,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        if FindNextChangeNotification(dir_h).is_err() {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            })
            .ok();
        if thread.is_none() {
            unsafe {
                let _ = FindCloseChangeNotification(dir_h);
                let _ = CloseHandle(stop);
            }
            return None;
        }
        Some(Self {
            stop: stop_raw,
            alive,
            thread,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
}

impl Drop for RootWatcher {
    fn drop(&mut self) {
        unsafe {
            let h = HANDLE(self.stop as *mut _);
            let _ = SetEvent(h);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            let _ = CloseHandle(h);
        }
    }
}

pub fn record_arrivals(settings: &mut Value, path: &str, names: &[String]) {
    if names.is_empty() {
        return;
    }
    if !settings["FolderViews"].is_object() {
        settings["FolderViews"] = json!({});
    }
    let view = &mut settings["FolderViews"][path];
    if !view.is_object() {
        *view = json!({});
    }
    if !view["Arrivals"].is_object() {
        view["Arrivals"] = json!({});
    }
    let stamp = shell::iso(shell::now());
    for name in names {
        view["Arrivals"][name] = stamp.clone().into();
    }
    if let Some(a) = view["Arrivals"].as_object_mut()
        && a.len() > 100
    {
        let mut ordered: Vec<_> = std::mem::take(a).into_iter().collect();
        ordered.sort_by(|(_, l), (_, r)| r.as_str().cmp(&l.as_str()));
        a.extend(ordered.into_iter().take(100));
    }
}

pub fn configured_folder(hwnd: HWND, path: &str, name: Option<&str>) -> windows::core::Result<()> {
    shell::configured_folder(hwnd, path, name)
}

pub fn empty_bin(hwnd: HWND) {
    if let Err(e) = shell::command(hwnd, &[], BIN, "empty")
        && !matches!(e.code().0 as u32, 0x800704c7 | 0x8000ffff)
    {
        crate::os::notice(hwnd, &e.message());
    }
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

pub fn folders(settings: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(root) = settings["StorageRoot"].as_str().filter(|s| !s.is_empty())
        && let Ok(items) = fs::read_dir(root)
    {
        let order: std::collections::HashMap<_, _> = strings(&settings["Folders"])
            .enumerate()
            .map(|(i, s)| (s.to_lowercase(), i))
            .collect();
        let mut names = items
            .flatten()
            .filter(|entry| {
                // 仅过滤隐藏目录（如 $RECYCLE.BIN / System Volume Information 均带 HIDDEN）；
                // 绝不误杀仅含 FILE_ATTRIBUTE_SYSTEM 的正常可见文件夹（如自定义图标 / desktop.ini / 特殊目录），
                // 且遇到云盘占位或重解析点 metadata 临时失败时不静默丢弃可见目录。
                let attrs = fs::symlink_metadata(entry.path())
                    .or_else(|_| entry.metadata())
                    .ok()
                    .map(|m| m.file_attributes());
                let visible = attrs.is_none_or(|a| a & FILE_ATTRIBUTE_HIDDEN.0 == 0);
                let is_dir = entry.file_type().map_or_else(
                    |_| entry.path().is_dir(),
                    |kind| kind.is_dir() || entry.path().is_dir(),
                );
                visible && is_dir
            })
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect::<Vec<_>>();
        names.sort_by_cached_key(|name| {
            let key = name.to_lowercase();
            (*order.get(&key).unwrap_or(&usize::MAX), key)
        });
        paths.extend(names.into_iter().filter_map(|name| {
            Path::new(root)
                .join(name)
                .into_os_string()
                .into_string()
                .ok()
        }));
    }
    paths.extend(
        strings(&settings["LinkedFolders"])
            .filter(|s| Path::new(s).is_absolute())
            .map(str::to_owned),
    );
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.trim_end_matches(['\\', '/']).to_lowercase()));
    paths
}

/// 小文件夹、设置共用的普通话首字母表。普通文本、不含汉字的文件名不触发分配。
fn initials(ch: char) -> u32 {
    if ch.is_ascii_alphabetic() {
        return 1 << (ch.to_ascii_lowercase() as u8 - b'a');
    }
    const FIRST: usize = 0x3000;
    if (ch as usize) < FIRST {
        return 0;
    }
    static MASKS: OnceLock<Vec<u32>> = OnceLock::new();
    let masks = MASKS.get_or_init(|| {
        let mut rows = include_str!("../../Assets/Search/UnihanPinyinInitials.txt").lines();
        let end = usize::from_str_radix(rows.next().unwrap(), 16).unwrap();
        let mut masks = vec![0u32; end + 1 - FIRST];
        for row in rows {
            let mut letters = row.chars();
            let Some(key) = letters.next() else { continue };
            let bit = 1 << (key as u8 - b'a');
            for han in letters {
                masks[han as usize - FIRST] |= bit;
            }
        }
        masks
    });
    masks.get(ch as usize - FIRST).copied().unwrap_or(0)
}

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let nb = needle_lower.as_bytes();
    if nb.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(nb.len())
        .any(|w| w.iter().zip(nb).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

pub(super) struct SearchQuery {
    terms: Vec<(String, bool)>,
}

impl SearchQuery {
    pub(super) fn new(query: &str) -> Self {
        let terms = query
            .trim()
            .split_whitespace()
            .map(|t| {
                let lower = t.to_lowercase();
                let ascii_alpha = lower.bytes().all(|b| b.is_ascii_alphabetic());
                (lower, ascii_alpha)
            })
            .collect();
        Self { terms }
    }

    pub(super) fn matches(&self, name: &str) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        let is_ascii = name.is_ascii();
        let lower_cell = OnceLock::new();
        let positions = OnceLock::new();
        self.terms.iter().all(|(term, ascii_alpha)| {
            if is_ascii {
                return term.is_ascii() && contains_ascii_ci(name, term);
            }
            let text = lower_cell.get_or_init(|| name.to_lowercase());
            if text.contains(term.as_str()) {
                return true;
            }
            if !*ascii_alpha {
                return false;
            }
            let masks = positions.get_or_init(|| {
                text.chars()
                    .filter(|c| {
                        !(c.is_whitespace()
                            || c.is_ascii_punctuation()
                            || "。，“”《》、（）【】「」：；—".contains(*c))
                    })
                    .map(|c| (initials(c), !c.is_ascii()))
                    .collect::<Vec<_>>()
            });
            masks.windows(term.len()).any(|group| {
                group
                    .iter()
                    .zip(term.bytes())
                    .all(|((mask, _), b)| mask & initials(b as char) != 0)
                    && group.iter().any(|(_, han)| *han)
            })
        })
    }
}

pub fn matches(name: &str, query: &str) -> bool {
    SearchQuery::new(query).matches(name)
}

/// 仅在没有明确指示时替用户选择拖放操作。系统仍负责协商源和目标允许的操作。
fn folder_keys(keys: u32, effects: u32, copy: bool, right_drag: bool, recycle: bool) -> u32 {
    const RIGHT: u32 = 2;
    const SHIFT: u32 = 4;
    const CTRL: u32 = 8;
    const ALT: u32 = 32;
    if right_drag || recycle || keys & (RIGHT | SHIFT | CTRL | ALT) != 0 {
        return keys;
    }
    match (copy, effects & 3) {
        (true, 1 | 3) => keys | CTRL,
        (false, 2 | 3) => keys | SHIFT,
        _ => keys,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_pinyin_search() {
        assert!(matches("Yuki 设计稿.PSD", "sjg PSD"));
        assert!(matches("重庆-日报.pdf", "cqrb"));
        assert!(matches("重庆-日报.pdf", "zqrb"));
        assert!(!matches("a-b-c.txt", "abc"));
        assert!(!matches("项目 01.doc", "xm docx"));
        assert!(matches("项目 01.doc", "   "));
    }

    #[test]
    fn drop_defaults_are_only_hints() {
        assert_eq!(folder_keys(1, 7, false, false, false), 5);
        assert_eq!(folder_keys(0, 7, true, false, false), 8);
        assert_eq!(folder_keys(0, 1, false, false, false), 0);
        assert_eq!(folder_keys(1, 2, true, false, false), 1);
        for copy in [false, true] {
            for keys in 0..64 {
                assert_eq!(folder_keys(keys, 7, copy, true, false), keys);
                assert_eq!(folder_keys(keys, 7, copy, false, true), keys);
                if keys & 46 != 0 {
                    assert_eq!(folder_keys(keys, 7, copy, false, false), keys);
                }
            }
        }
    }

    #[test]
    fn record_arrivals_stamps_closed_inbox_drops_and_caps_history() {
        let mut s = json!({});
        let names: Vec<String> = (0..110).map(|i| format!("file-{i}.txt")).collect();
        record_arrivals(&mut s, r"C:\Inbox", &names);
        let map = s["FolderViews"][r"C:\Inbox"]["Arrivals"].as_object().unwrap();
        assert_eq!(map.len(), 100);
        assert!(map.values().all(|v| v.as_str().is_some_and(|t| t.ends_with('Z'))));
    }

    #[test]
    fn folders_keeps_system_attributed_visible_dirs_and_rejects_dead_watcher() {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_SYSTEM, FILE_FLAGS_AND_ATTRIBUTES,
            SetFileAttributesW,
        };
        let root = std::env::temp_dir().join(format!("yukidesk_folders_attr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let normal = root.join("普通目录");
        let custom_icon = root.join("自定义图标目录");
        let hidden = root.join("系统隐藏目录");
        fs::create_dir_all(&normal).unwrap();
        fs::create_dir_all(&custom_icon).unwrap();
        fs::create_dir_all(&hidden).unwrap();
        unsafe {
            SetFileAttributesW(
                &HSTRING::from(custom_icon.as_os_str()),
                FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_SYSTEM.0),
            )
            .unwrap();
            SetFileAttributesW(
                &HSTRING::from(hidden.as_os_str()),
                FILE_FLAGS_AND_ATTRIBUTES(
                    FILE_ATTRIBUTE_DIRECTORY.0
                        | FILE_ATTRIBUTE_HIDDEN.0
                        | FILE_ATTRIBUTE_SYSTEM.0,
                ),
            )
            .unwrap();
        }
        let s = json!({
            "StorageRoot": root.to_string_lossy(),
            "Folders": [],
            "LinkedFolders": []
        });
        let found = folders(&s);
        assert!(
            found.iter().any(|p| p.ends_with("普通目录")),
            "普通目录应保留: {found:?}"
        );
        assert!(
            found.iter().any(|p| p.ends_with("自定义图标目录")),
            "仅带 FILE_ATTRIBUTE_SYSTEM（如自定义图标/desktop.ini）的可见目录不应被误杀: {found:?}"
        );
        assert!(
            !found.iter().any(|p| p.ends_with("系统隐藏目录")),
            "带 FILE_ATTRIBUTE_HIDDEN 的隐藏目录应过滤: {found:?}"
        );
        let missing = root.join("does_not_exist_dir");
        assert!(
            RootWatcher::start(&missing.to_string_lossy(), HWND(1 as *mut _)).is_none(),
            "不存在的存储目录不得创建僵尸 RootWatcher"
        );
        unsafe {
            let _ = SetFileAttributesW(
                &HSTRING::from(custom_icon.as_os_str()),
                FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_DIRECTORY.0),
            );
            let _ = SetFileAttributesW(
                &HSTRING::from(hidden.as_os_str()),
                FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_DIRECTORY.0),
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}
