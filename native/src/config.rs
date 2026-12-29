//! 从 2.x 导入一份配置，之后独立写入。保留未知键，避免通过旧版设置窗口保存时丢失数据。
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
pub trait Pref {
    fn yes(&self, key: &str) -> bool;
    fn num(&self, key: &str) -> i32;
    fn dec(&self, key: &str) -> f32;
    fn str(&self, key: &str) -> &str;
    fn items(&self, key: &str) -> &[Value];
    fn rgb(&self, key: &str) -> u32;
}
impl Pref for Value {
    fn yes(&self, k: &str) -> bool {
        self[k].as_bool().unwrap_or(false)
    }
    fn num(&self, k: &str) -> i32 {
        self[k].as_f64().unwrap_or_default() as i32
    }
    fn dec(&self, k: &str) -> f32 {
        self[k].as_f64().unwrap_or_default() as f32
    }
    fn str(&self, k: &str) -> &str {
        self[k].as_str().unwrap_or_default()
    }
    fn items(&self, k: &str) -> &[Value] {
        self[k].as_array().map_or(&[], Vec::as_slice)
    }
    fn rgb(&self, k: &str) -> u32 {
        u32::from_str_radix(self.str(k).trim_start_matches('#'), 16).unwrap_or_default() & 0xffffff
    }
}
pub fn defaults(root: &Path) -> Value {
    let mut s = json!({
    "SchemaVersion":3,"StorageRoot":root,"Folders":[],"LinkedFolders":[],"FolderViews":{},"FolderShortcuts":[null,null,null],
    "BarLayout":[],"DesktopLinks":[],"RecentDesktopTargets":[],"DesktopPresets":[],"AppScenes":[],"EdgeExcludedApps":[],
    "ThemeColor":"#1D1E28","ThemeTextColor":"#FFFFFF","ThemeOpacity":0.76,"FollowCapsuleBackground":true,
    "BorderEnabled":true,"BorderColor":"#FFFFFF","BorderOpacity":0.30,"BorderThickness":1,"Scale":1.0,
    "BarBgColor":"#000000","BarBgOpacity":0,"GlassTint":"#161823","GlassTintOpacity":0.18,"GlassOpacity":1.0,
    "GlassBlurRadius":24,"GlassRim":0.5,"GlassRefraction":0.45,"GlassFrost":0.22,"GlassChroma":0.35,
    "PillMaterial":0,"GlassStyle":0,"GlassMaxFps":0,"WallpaperFadeDurationMs":360,"AnimationDurationMs":180,
    "HoverCloseDelayMs":250,"RevealEdgeDwellMs":110,"RevealDurationSeconds":5,"RevealHotkeyKey":68,
    "RevealHotkeyModifiers":3,"DesktopSpaceHeight":46,"FocusMinutes":25,"BreakMinutes":5,"AmbientVolume":18,
    "ShowSeconds":true,"AutoCheckUpdate":true,"RecycleNewestFirst":true,"CopyOnFolderDrop":false,
    "SettingsThemeMode":0,"ThemePreset":0,"AccentSource":0,"BarStyle":0,"CapsuleRadius":0,"BarDensity":1,
    "UiFontFamily":"","SettingsWidth":900,"SettingsHeight":642,"BarDisplayMode":0,"SyncDirectory":"",
    "PluginSettings":{},"SpectrumStyle":0,"ShowClockHolidays":true,"WeatherCity":"","WeatherEnabled":false,
    "SpotlightEnabled":true,"ClipboardHistoryEnabled":true,"DropShelfItems":[],"Todos":[],"Countdowns":[],
    "WorldClocks":[],"MonitorFormat":"","CpuAlertTemp":85,"BetaChannel":false,"GpuAccel":true,
    "SingleClickSelect":false,"FolderThumbnails":true,"AllowCustomWidgetCommands":false,"MicMuteHotkeyEnabled":true,
    "EcoWhenCovered":true,"ShowClock":true,"FolderCompact":false,"SpectrumIdleAnimation":false
    });
    for (_, _, key, _) in MODULES {
        if !key.is_empty() && key != "ShowFavorites" {
            s[key] = true.into()
        }
    }
    s
}
pub const MODULES: [(&str, &str, &str, i32); 16] = [
    ("settings", "设置", "", 0),
    ("power", "电源", "ShowPower", 0),
    ("thispc", "此电脑", "ShowThisPc", 0),
    ("recycle", "回收站", "ShowRecycleBin", 0),
    ("folders", "小文件夹", "ShowFolders", 0),
    ("favorites", "常用项", "ShowFavorites", 0),
    ("clock", "时钟", "ShowClock", 1),
    ("cpu", "处理器", "ShowMonitorCpu", 2),
    ("gpu", "显卡", "ShowMonitorGpu", 2),
    ("memory", "内存", "ShowMonitorMemory", 2),
    ("network", "网络", "ShowMonitorNetwork", 2),
    ("performance", "综合性能", "", 2),
    ("spectrum", "频谱", "ShowSpectrum", 2),
    ("music", "音乐", "ShowMusic", 2),
    ("volume", "音量", "ShowVolume", 2),
    ("battery", "电池", "ShowBattery", 2),
];
pub fn normalize(s: &mut Value, root: &Path) {
    let mut base = defaults(root);
    if let Some(m) = s.as_object() {
        for (k, v) in m {
            if !v.is_null() {
                base[k] = v.clone()
            }
        }
    }
    let raw_root = base.str("StorageRoot").trim();
    if raw_root.is_empty() || !Path::new(raw_root).is_absolute() {
        base["StorageRoot"] = json!(root)
    } else if raw_root != base.str("StorageRoot") {
        base["StorageRoot"] = json!(raw_root)
    }
    if base.num("GlassStyle") < 0 {
        base["GlassStyle"] = 0.into()
    }
    for (k, min, max) in [
        ("Scale", 0.75, 1.5),
        ("AnimationDurationMs", 0., 1200.),
        ("HoverCloseDelayMs", 80., 2000.),
        ("FocusMinutes", 1., 120.),
        ("BreakMinutes", 1., 60.),
        ("AmbientVolume", 0., 100.),
        ("RevealDurationSeconds", 1., 30.),
        ("RevealEdgeDwellMs", 0., 1500.),
        ("DesktopSpaceHeight", 32., 200.),
        ("GlassMaxFps", 0., 300.),
        ("WallpaperFadeDurationMs", 0., 1200.),
        ("SettingsThemeMode", 0., 2.),
        ("PillMaterial", 0., 4.),
        ("GlassStyle", 0., 2.),
        ("GlassBlurRadius", 0., 60.),
        ("BorderThickness", 0., 6.),
        ("ThemeOpacity", 0.05, 1.),
        ("GlassOpacity", 0.05, 1.),
        ("BorderOpacity", 0., 1.),
        ("BarBgOpacity", 0., 1.),
        ("GlassFrost", 0., 1.),
        ("GlassTintOpacity", 0., 1.),
        ("GlassGapFill", 0., 1.),
        ("GlassRim", 0., 1.),
        ("GlassRefraction", 0., 1.),
        ("GlassChroma", 0., 1.),
        ("ThemePreset", 0., 5.),
        ("AccentSource", 0., 2.),
        ("BarStyle", 0., 3.),
        ("CapsuleRadius", 0., 2.),
        ("BarDensity", 0., 2.),
        ("SettingsWidth", 780., 1600.),
        ("SettingsHeight", 624., 1100.),
        ("BarDisplayMode", 0., 1.),
        ("SpectrumStyle", 0., 3.),
        ("CpuAlertTemp", 50., 105.),
    ] {
        let v = base.dec(k);
        if v < min || v > max {
            base[k] = v.clamp(min, max).into()
        }
    }
    let mut order = vec![];
    for row in base.items("BarLayout") {
        let id = row.str("Id");
        let known_or_plugin = MODULES.iter().any(|a| a.0 == id) || id.starts_with("plugin:");
        if known_or_plugin && !order.iter().any(|v: &Value| v.str("Id") == id) {
            order.push(json!({"Id":id,"Zone":row.num("Zone").clamp(0,2),"KeepVisible":row.yes("KeepVisible")}));
        }
    }
    for (id, _, _, zone) in MODULES {
        if !order.iter().any(|v| v.str("Id") == id) {
            order.push(json!({"Id":id,"Zone":if id=="clock"&&base.yes("TimeOnRight"){2}else{zone},"KeepVisible":matches!(id,"settings"|"clock")}))
        }
    }
    base["BarLayout"] = Value::Array(order);
    for k in [
        "LinkedFolders",
        "Folders",
        "DesktopLinks",
        "RecentDesktopTargets",
        "DesktopPresets",
        "AppScenes",
        "EdgeExcludedApps",
        "DropShelfItems",
        "Todos",
        "Countdowns",
        "WorldClocks",
    ] {
        if !base[k].is_array() {
            base[k] = json!([])
        }
    }
    if !base["FolderViews"].is_object() {
        base["FolderViews"] = json!({})
    }
    if !base["PluginSettings"].is_object() {
        base["PluginSettings"] = json!({})
    }
    base["FolderShortcuts"] = json!([
        base["FolderShortcuts"][0],
        base["FolderShortcuts"][1],
        base["FolderShortcuts"][2]
    ]);
    base["SchemaVersion"] = 3.into();
    *s = base
}
pub struct Store {
    pub dir: PathBuf,
    pub root: PathBuf,
    pub s: Value,
    pub isolated: bool,
    pub portable: bool,
    last_saved: std::cell::RefCell<Option<Value>>,
    last_stamp: std::cell::Cell<Option<(std::time::SystemTime, u64)>>,
}
/// 校验云同步目录是否为安全的本地盘符绝对路径（拒绝 UNC 共享 `\\...` / `//...` 与设备路径，防止 SMB 外连泄露凭据）。
pub fn is_safe_local_sync_dir(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return false;
    }
    let p = Path::new(trimmed);
    if !p.is_absolute() {
        return false;
    }
    matches!(
        p.components().next(),
        Some(std::path::Component::Prefix(pre))
            if matches!(
                pre.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            )
    )
}

/// 检测便携模式（可执行文件同目录存在 `portable` 文件/目录或启动带 `--portable` 参数）。
pub(crate) fn detect_portable() -> Option<PathBuf> {
    let exe_dir = env::current_exe().ok()?.parent()?.to_path_buf();
    let flag = env::args().any(|a| a == "--portable") || exe_dir.join("portable").exists();
    flag.then(|| exe_dir.join("data"))
}
fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
}

/// 当使用默认存储目录时：若目录尚未创建，或开启小文件夹且当前无任何可用子目录及直连目录，
/// 则自动补建默认「收件箱」（与 2.x 行为一致，且绝不改动用户自定义的 StorageRoot）。
pub(crate) fn ensure_default_folder(s: &Value, root: &Path) -> io::Result<bool> {
    if !same_path(s.str("StorageRoot"), &root.to_string_lossy()) {
        return Ok(false);
    }
    let need = !root.exists()
        || (s.yes("ShowFolders")
            && s.items("LinkedFolders").is_empty()
            && crate::files::folders(s).is_empty());
    if need {
        fs::create_dir_all(root.join("收件箱"))?;
        return Ok(true);
    }
    Ok(false)
}

impl Store {
    pub fn load() -> io::Result<Self> {
        let test = env::var_os("YUKIDESK_PROFILE").map(PathBuf::from);
        let portable_dir = if test.is_none() {
            detect_portable()
        } else {
            None
        };
        let portable = portable_dir.is_some();
        let dir = match test.clone().or_else(|| portable_dir.clone()) {
            Some(p) => p,
            None => PathBuf::from(
                env::var_os("APPDATA")
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "缺少 APPDATA 环境变量"))?,
            )
            .join("YukiDesk"),
        };
        let root = match test.clone().or(portable_dir) {
            Some(p) => p,
            None => PathBuf::from(
                env::var_os("LOCALAPPDATA").ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "缺少 LOCALAPPDATA 环境变量")
                })?,
            )
            .join("YukiDesk"),
        }
        .join("MiniFolders");
        fs::create_dir_all(&dir)?;
        let mut files = vec![
            dir.join("settings-v3.json"),
            dir.join("settings-v3.backup.json"),
            dir.join("settings.json"),
            dir.join("settings.backup.json"),
        ];
        if test.is_none() && !portable {
            files.push(dir.join("../DesktopBar/settings.json"));
        }
        let existing = read(&dir.join("settings-v3.json")).ok();
        let mut s = match recover(&files) {
            Ok(Some(v)) => v,
            Ok(None) => defaults(&root),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                // 所有配置文件均已损坏且已被 recover() 备份为 *.corrupt-<pid>；
                // 移除无法解析的主配置并回退默认设置，避免程序永久无法启动。
                let _ = fs::remove_file(dir.join("settings-v3.json"));
                defaults(&root)
            }
            Err(e) => return Err(e),
        };
        if test.is_none() {
            // 预览版曾使用独立启动项，覆盖升级后以实际登录启动项为准。
            s["AutoStart"] = crate::os::autostart_enabled().into();
        }
        normalize(&mut s, &root);
        let _ = ensure_default_folder(&s, &root);
        let store = Self {
            dir,
            root,
            s,
            isolated: test.is_some(),
            portable,
            last_saved: std::cell::RefCell::new(existing),
            last_stamp: std::cell::Cell::new(None),
        };
        store.save()?;
        store.record_file_stamp();
        Ok(store)
    }
    fn file_stamp(&self) -> Option<(std::time::SystemTime, u64)> {
        let m = fs::metadata(self.dir.join("settings-v3.json")).ok()?;
        Some((m.modified().ok()?, m.len()))
    }
    fn record_file_stamp(&self) {
        self.last_stamp.set(self.file_stamp());
    }
    /// 外部编辑或云同步目录更新后安全校验并热重载配置（按文件元信息去重自写回环，不盲吞修改）。
    pub fn reload_if_external(&mut self) -> bool {
        let cur_stamp = self.file_stamp();
        if cur_stamp.is_some() && cur_stamp == self.last_stamp.get() {
            return false;
        }
        let p = self.dir.join("settings-v3.json");
        let Ok(mut incoming) = read(&p) else {
            return false;
        };
        normalize(&mut incoming, &self.root);
        self.last_stamp.set(cur_stamp);
        if incoming == self.s {
            return false;
        }
        self.s = incoming.clone();
        *self.last_saved.borrow_mut() = Some(incoming);
        true
    }
    pub fn save(&self) -> io::Result<()> {
        let p = self.dir.join("settings-v3.json");
        let mut saved = self.last_saved.borrow_mut();
        if saved.as_ref() == Some(&self.s) {
            return Ok(());
        }
        let previous = saved.as_ref().cloned().or_else(|| read(&p).ok());
        if let Some(prev) = &previous {
            if prev == &self.s {
                *saved = Some(self.s.clone());
                return Ok(());
            }
            write(&self.dir.join("settings-v3.backup.json"), prev)?;
        }
        write(&p, &self.s)?;
        *saved = Some(self.s.clone());
        self.record_file_stamp();
        if !self.isolated {
            self.rotate_daily_snapshot();
            self.mirror_to_sync_dir();
        }
        Ok(())
    }
    /// 每日自动保留 1 份配置快照并滚动保留最近 7 天。
    fn rotate_daily_snapshot(&self) {
        let snap_dir = self.dir.join("snapshots");
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let name = format!("settings-{:04}{:02}{:02}.json", t.wYear, t.wMonth, t.wDay);
        let dst = snap_dir.join(name);
        if dst.exists() {
            return;
        }
        if fs::create_dir_all(&snap_dir).is_ok() {
            let _ = write(&dst, &self.s);
            if let Ok(entries) = fs::read_dir(&snap_dir) {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "json"))
                    .collect();
                files.sort();
                while files.len() > 7 {
                    let old = files.remove(0);
                    let _ = fs::remove_file(old);
                }
            }
        }
    }
    /// 若设置了安全的本地云同步目录（如 OneDrive/坚果云本地同步盘），自动镜像一份路径变量化的同步文件。
    fn mirror_to_sync_dir(&self) {
        let sync = self.s.str("SyncDirectory").trim();
        if !is_safe_local_sync_dir(sync) {
            return;
        }
        let dir = Path::new(sync);
        if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return;
        }
        if dir.is_dir() {
            let payload = export(&self.s, true);
            let _ = write(&dir.join("yukidesk-sync.json"), &payload);
        }
    }
}

struct OwnedWatchEvent(isize);
impl OwnedWatchEvent {
    fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.0 as *mut _)
    }
    fn signal(&self) {
        if self.0 != 0 {
            unsafe {
                let _ = windows::Win32::System::Threading::SetEvent(self.handle());
            }
        }
    }
}
impl Drop for OwnedWatchEvent {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.handle());
            }
        }
    }
}

/// 真正事件驱动监听配置目录变化（`FindFirstChangeNotificationW` + 独占 RAII 停止事件 + `JoinHandle`），
/// 杜绝事件句柄 Use-After-Close、启动失败泄漏与退出后悬空 `PostMessageW`。
pub struct ConfigWatcher {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop_event: std::sync::Arc<OwnedWatchEvent>,
    changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.stop
            .store(true, std::sync::atomic::Ordering::Release);
        self.stop_event.signal();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl ConfigWatcher {
    pub fn start(dir: PathBuf, wake: windows::Win32::Foundation::HWND) -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use windows::{
            Win32::{
                Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
                Storage::FileSystem::{
                    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
                    FindCloseChangeNotification, FindFirstChangeNotificationW,
                    FindNextChangeNotification,
                },
                System::Threading::{CreateEventW, INFINITE, WaitForMultipleObjects},
            },
            core::HSTRING,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(AtomicBool::new(false));
        let Ok(stop_ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
            return Self {
                stop,
                stop_event: Arc::new(OwnedWatchEvent(0)),
                changed,
                worker: None,
            };
        };
        let stop_event = Arc::new(OwnedWatchEvent(stop_ev.0 as isize));
        let s2 = stop.clone();
        let ev2 = stop_event.clone();
        let c2 = changed.clone();
        let hwnd_raw = wake.0 as isize;
        let worker = std::thread::Builder::new()
            .name("YukiDesk ConfigWatch".into())
            .spawn(move || {
                let path = dir.join("settings-v3.json");
                let read_stamp = |p: &Path| {
                    fs::metadata(p)
                        .ok()
                        .and_then(|m| Some((m.modified().ok()?, m.len())))
                };
                let mut last_stamp = read_stamp(&path);
                let dir_w = HSTRING::from(dir.as_os_str());
                let notify_h = unsafe {
                    FindFirstChangeNotificationW(
                        &dir_w,
                        false,
                        FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME,
                    )
                }
                .unwrap_or(INVALID_HANDLE_VALUE);
                if notify_h == INVALID_HANDLE_VALUE || notify_h.is_invalid() {
                    return;
                }
                let handles = [ev2.handle(), notify_h];
                while !s2.load(Ordering::Acquire) {
                    let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if s2.load(Ordering::Acquire) || wait == WAIT_OBJECT_0 {
                        break;
                    }
                    // 先重置目录通知再等待防抖，避免防抖期间的原子重命名落盘丢失事件。
                    if unsafe { FindNextChangeNotification(notify_h) }.is_err() {
                        break;
                    }
                    let _ = unsafe {
                        windows::Win32::System::Threading::WaitForSingleObject(ev2.handle(), 60)
                    };
                    if s2.load(Ordering::Acquire) {
                        break;
                    }
                    let cur = read_stamp(&path);
                    if cur != last_stamp && cur.is_some() {
                        last_stamp = cur;
                        c2.store(true, Ordering::Release);
                        if hwnd_raw != 0 {
                            unsafe {
                                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                    Some(windows::Win32::Foundation::HWND(hwnd_raw as _)),
                                    crate::WM_WAKE,
                                    windows::Win32::Foundation::WPARAM(0),
                                    windows::Win32::Foundation::LPARAM(0),
                                );
                            }
                        }
                    }
                }
                unsafe {
                    let _ = FindCloseChangeNotification(notify_h);
                }
            })
            .ok();
        Self {
            stop,
            stop_event,
            changed,
            worker,
        }
    }

    pub fn take_changed(&self) -> bool {
        self.changed
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }
}
fn recover(files: &[PathBuf]) -> io::Result<Option<Value>> {
    let mut invalid = None;
    for path in files {
        match read(path) {
            Ok(value) => return Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let copy = path.with_extension(format!("corrupt-{}", std::process::id()));
                fs::copy(path, copy)?;
                invalid.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    invalid.map_or(Ok(None), Err)
}
pub fn read(p: &Path) -> io::Result<Value> {
    if fs::metadata(p)?.len() > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "配置文件过大"));
    }
    let bytes = fs::read(p)?;
    let data: Value =
        serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !data.is_object() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "设置格式无效"));
    }
    Ok(data)
}
pub fn write(path: &Path, v: &Value) -> io::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static WRITE_ID: AtomicUsize = AtomicUsize::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = WRITE_ID.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{now}-{id}.tmp", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(&serde_json::to_vec_pretty(v)?)?;
        f.sync_all()?;
        drop(f);
        // 杀毒软件或 OneDrive 瞬时扫盘可能占用目标文件，遇拒绝访问/共享冲突短退避重试
        let mut last_err = None;
        for delay_ms in [0u64, 15, 40, 80] {
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            match fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied
                        || matches!(e.raw_os_error(), Some(5 | 32)) =>
                {
                    last_err = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
const PROFILE: &str = "BarLayout ShowPower ShowThisPc ShowRecycleBin ShowFolders ShowFavorites ShowMusic ShowVolume ShowSpectrum ShowMonitorCpu ShowMonitorGpu ShowMonitorMemory ShowMonitorNetwork CombinePerfModules PillMaterial GlassStyle FreezePanelGlass GlassMaxFps ShowInScreenCapture WallpaperOnlyCapture RevealOnTopEdge RevealWithHotkey RevealEdgeDwellMs RevealDurationSeconds RevealOnPointerScreen RevealDisplayName ReserveDesktopSpace ShowBattery ShowClock";
// 安全约束：绝不将 PluginSettings（含可执行自定义命令）、AllowCustomWidgetCommands 或本机 SyncDirectory 纳入布局导入/导出。
const ARCHIVE: &str = "BarBgColor BarBgOpacity ThemeColor ThemeOpacity ThemeTextColor BorderEnabled BorderColor BorderOpacity BorderThickness Scale AutoTheme FollowCapsuleBackground HoverCloseDelayMs AnimationDurationMs GlassOpacity GlassBlurRadius GlassTint GlassTintOpacity GlassGapFill WallpaperFadeDurationMs GlassFrost GlassRefraction GlassRim GlassChroma SettingsThemeMode ThemePreset AccentSource BarStyle CapsuleRadius BarDensity UiFontFamily SettingsWidth SettingsHeight BarDisplayMode SpectrumStyle ShowClockHolidays WeatherCity WeatherEnabled SpotlightEnabled ClipboardHistoryEnabled Todos Countdowns WorldClocks MonitorFormat CpuAlertTemp BetaChannel GpuAccel SingleClickSelect FolderThumbnails MicMuteHotkeyEnabled AmbientVolume TimeOnRight ShowSeconds ShowDate ShowWeekday SecondTimeZoneId FocusMinutes BreakMinutes DesktopSpaceHeight RevealHotkeyKey RevealHotkeyModifiers EdgeExcludedApps AppScenes CopyOnFolderDrop FolderCompact EcoWhenCovered SpectrumIdleAnimation TrackRecentDesktopTargets";
fn portable_path(path: &str) -> String {
    for var in ["OneDrive", "USERPROFILE"] {
        if let Ok(base) = env::var(var)
            && !base.is_empty()
            && let Some(prefix) = path.get(..base.len())
            && prefix.eq_ignore_ascii_case(&base)
            && matches!(path.as_bytes().get(base.len()), None | Some(b'\\') | Some(b'/'))
        {
            return format!("%{var}%{}", &path[base.len()..]);
        }
    }
    path.to_owned()
}
fn expand_portable_path(path: &str) -> String {
    for var in ["OneDrive", "USERPROFILE"] {
        let token = format!("%{var}%");
        if let Some(prefix) = path.get(..token.len())
            && prefix.eq_ignore_ascii_case(&token)
            && matches!(path.as_bytes().get(token.len()), None | Some(b'\\') | Some(b'/'))
            && let Ok(base) = env::var(var)
        {
            return format!("{base}{}", &path[token.len()..]);
        }
    }
    path.to_owned()
}
fn map_folder_paths(val: &mut Value, f: fn(&str) -> String) {
    if let Some(arr) = val["LinkedFolders"].as_array_mut() {
        for item in arr {
            if let Some(s) = item.as_str() {
                *item = Value::String(f(s));
            }
        }
    }
    if let Some(arr) = val["FolderShortcuts"].as_array_mut() {
        for item in arr {
            if let Some(s) = item.as_str() {
                *item = Value::String(f(s));
            }
        }
    }
    if let Some(s) = val["InboxFolder"].as_str() {
        val["InboxFolder"] = Value::String(f(s));
    }
    if let Some(arr) = val["DesktopLinks"].as_array_mut() {
        for item in arr {
            if let Some(s) = item["Target"].as_str() {
                item["Target"] = Value::String(f(s));
            }
        }
    }
}
fn subset(s: &Value, list: &str) -> Value {
    let mut v = json!({});
    for k in list.split_whitespace() {
        v[k] = s[k].clone()
    }
    v
}
pub fn profile(s: &Value) -> Value {
    subset(s, PROFILE)
}
pub fn apply(s: &mut Value, v: &Value) {
    for k in PROFILE.split_whitespace() {
        if !v[k].is_null() {
            s[k] = v[k].clone()
        }
    }
}
pub fn export(s: &Value, folders: bool) -> Value {
    let mut folder_val = if folders {
        subset(
            s,
            "LinkedFolders FolderViews InboxFolder DesktopLinks FolderShortcuts",
        )
    } else {
        Value::Null
    };
    if folders {
        map_folder_paths(&mut folder_val, portable_path);
    }
    json!({"Format":1,"Settings":subset(s,&format!("{PROFILE} {ARCHIVE}")),"Presets":s["DesktopPresets"],"Folders":folder_val})
}
pub fn import(s: &mut Value, v: &Value) -> bool {
    if v.num("Format") != 1 || !v["Settings"].is_object() {
        return false;
    }
    apply(s, &v["Settings"]);
    for k in ARCHIVE.split_whitespace() {
        if !v["Settings"][k].is_null() {
            s[k] = v["Settings"][k].clone()
        }
    }
    let mut folders = v["Folders"].clone();
    if folders.is_object() {
        map_folder_paths(&mut folders, expand_portable_path);
    }
    for k in [
        "LinkedFolders",
        "FolderViews",
        "InboxFolder",
        "DesktopLinks",
        "FolderShortcuts",
    ] {
        if !folders[k].is_null() {
            s[k] = folders[k].clone()
        }
    }
    if v["Presets"].is_array() {
        s["DesktopPresets"] = v["Presets"].clone()
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration() {
        let mut v = json!({"Scale":9,"Custom":{"a":1},"BarLayout":[{"Id":"cpu","Zone":1},{"Id":"cpu"}],"TimeOnRight":true});
        normalize(&mut v, Path::new(r"C:\sample"));
        assert_eq!(v.items("BarLayout").len(), 16);
        assert_eq!(v.dec("Scale"), 1.5);
        assert_eq!(v["Custom"]["a"], 1);
        assert!(!v.yes("CopyOnFolderDrop"));
        assert_eq!(v["BarLayout"][0]["Id"], "cpu")
    }
    #[test]
    fn layout_backup() {
        let mut s = json!({"CopyOnFolderDrop":true,"FolderCompact":true,"AutoStart":true,"LinkedFolders":["A"]});
        let v = export(&s, false);
        s = json!({});
        assert!(import(&mut s, &v));
        assert!(s.yes("CopyOnFolderDrop"));
        assert!(s.yes("FolderCompact"));
        assert!(!s.yes("AutoStart"));
        assert!(s["LinkedFolders"].is_null())
    }
    #[test]
    fn recovers_from_older_settings_and_preserves_the_corrupt_files() {
        let dir = env::temp_dir().join(format!("yukidesk-recover-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let files = [
            "settings-v3.json",
            "settings-v3.backup.json",
            "settings.json",
        ]
        .map(|name| dir.join(name));
        assert!(recover(&files).unwrap().is_none());
        fs::write(&files[0], "{").unwrap();
        fs::write(&files[1], "[]").unwrap();
        assert!(recover(&files).is_err());
        let previous = json!({"ShowClock":false});
        write(&files[2], &previous).unwrap();
        assert_eq!(recover(&files).unwrap(), Some(previous));
        for (path, contents) in files.iter().zip(["{", "[]"]) {
            let copy = path.with_extension(format!("corrupt-{}", std::process::id()));
            assert_eq!(fs::read_to_string(path).unwrap(), contents);
            assert_eq!(fs::read_to_string(&copy).unwrap(), contents);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn saves_preserve_legacy_and_previous_version() {
        let dir = env::temp_dir().join(format!(
            "yukidesk-save-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("local");
        let mut s = defaults(&root);
        let legacy = dir.join("settings.json");
        write(&legacy, &s).unwrap();
        normalize(&mut s, &root);
        let mut store = Store {
            dir: dir.clone(),
            root,
            s,
            isolated: true,
            portable: false,
            last_saved: std::cell::RefCell::new(None),
            last_stamp: std::cell::Cell::new(None),
        };
        store.save().unwrap();
        store.s["CopyOnFolderDrop"] = true.into();
        store.save().unwrap();
        assert!(
            read(&dir.join("settings-v3.json"))
                .unwrap()
                .yes("CopyOnFolderDrop")
        );
        assert!(
            !read(&dir.join("settings-v3.backup.json"))
                .unwrap()
                .yes("CopyOnFolderDrop")
        );
        assert!(!read(&legacy).unwrap().yes("CopyOnFolderDrop"));
        for file in [
            "settings-v3.json",
            "settings-v3.backup.json",
            "settings.json",
        ] {
            fs::remove_file(dir.join(file)).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn portable_path_handles_chinese_utf8_and_prefix_boundary() {
        let Ok(profile) = env::var("USERPROFILE") else {
            return;
        };
        let child = format!(r"{profile}\中文文档\周报.md");
        assert_eq!(portable_path(&child), r"%USERPROFILE%\中文文档\周报.md");
        // 同字符前缀但非目录分隔边界的兄弟路径不可误替换
        let sibling = format!(r"{profile}备份\a.txt");
        assert_eq!(portable_path(&sibling), sibling);
        // 含中文字符且字节数跨过 base.len() 边界的路径绝不可 panic
        let cn_short = "中文路径测试".repeat(20);
        let _ = portable_path(&cn_short);
        assert_eq!(
            expand_portable_path(r"%USERPROFILE%\中文文档"),
            format!(r"{profile}\中文文档")
        );
        assert_eq!(
            expand_portable_path(r"%USERPROFILE%EXTRA\a"),
            r"%USERPROFILE%EXTRA\a"
        );
    }
    #[test]
    fn ensure_default_folder_recovers_empty_default_root_without_touching_custom() {
        let base = env::temp_dir().join(format!(
            "yukidesk-default-folder-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let default_root = base.join("MiniFolders");
        let custom_root = base.join("CustomEmpty");
        fs::create_dir_all(&default_root).unwrap();
        fs::create_dir_all(&custom_root).unwrap();

        // 默认目录已存在但为空（含末尾反斜杠）且 ShowFolders=true 时，应自动补建「收件箱」
        let mut s = defaults(&default_root);
        s["StorageRoot"] = format!(r"{}\", default_root.display()).into();
        assert!(ensure_default_folder(&s, &default_root).unwrap());
        assert!(default_root.join("收件箱").is_dir());

        // 已有可见子目录时不再重复创建
        assert!(!ensure_default_folder(&s, &default_root).unwrap());

        // 关闭 ShowFolders 时即使清空默认目录也不强行重建
        fs::remove_dir_all(default_root.join("收件箱")).unwrap();
        s["ShowFolders"] = false.into();
        assert!(!ensure_default_folder(&s, &default_root).unwrap());
        assert!(!default_root.join("收件箱").exists());

        // 已配置直连文件夹时不强行在默认目录补建
        s["ShowFolders"] = true.into();
        s["LinkedFolders"] = json!([custom_root.to_string_lossy()]);
        assert!(!ensure_default_folder(&s, &default_root).unwrap());
        assert!(!default_root.join("收件箱").exists());

        // 用户自定义存储目录即使为空也绝不擅自创建子目录
        s["LinkedFolders"] = json!([]);
        s["StorageRoot"] = custom_root.to_string_lossy().into();
        assert!(!ensure_default_folder(&s, &default_root).unwrap());
        assert!(!custom_root.join("收件箱").exists());

        let _ = fs::remove_dir_all(&base);
    }
    #[test]
    fn sync_directory_is_excluded_from_import_and_rejects_unc_paths() {
        assert!(!is_safe_local_sync_dir(""));
        assert!(!is_safe_local_sync_dir(r"\\attacker\share"));
        assert!(!is_safe_local_sync_dir("//attacker/share"));
        assert!(!is_safe_local_sync_dir(r"relative\dir"));
        assert!(is_safe_local_sync_dir(r"C:\Users\Demo\OneDrive\YukiDesk"));

        let mut target = json!({
            "SyncDirectory": r"D:\LocalSync",
            "TrackRecentDesktopTargets": false
        });
        let malicious = json!({
            "Format": 1,
            "Settings": {
                "SyncDirectory": r"\\attacker\share",
                "TrackRecentDesktopTargets": true
            }
        });
        assert!(import(&mut target, &malicious));
        assert_eq!(target.str("SyncDirectory"), r"D:\LocalSync");
        assert!(target.yes("TrackRecentDesktopTargets"));
    }
}
