#![windows_subsystem = "windows"]
#![recursion_limit = "256"]
mod actions;
mod audio;
mod bar;
mod clock;
mod config;
mod diagnostics;
mod draw;
mod files;
mod flyout;
mod glass;
mod jobs;
mod launch;
mod manage;
mod metrics;
mod os;
mod panels;
mod platform;
mod quick;
mod settings;
mod updater;
mod window_motion;
use bar::Pill;
use config::{Pref, Store};
use draw::Canvas;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    env, fs,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Ole::*, Threading::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};
thread_local! {static APP:RefCell<Option<App>>=const{RefCell::new(None)};}
const TIME: usize = 1;
const TRIGGER: u32 = WM_APP + 4;
const DRAG: u32 = WM_APP + 5;
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}
fn pos(hwnd: HWND, dpi: f32) -> (f32, f32) {
    let r = os::bounds(hwnd);
    let p = os::cursor();
    ((p.x - r.left) as f32 / dpi, (p.y - r.top) as f32 / dpi)
}
fn log(err: impl std::fmt::Display) {
    use std::io::Write;
    let dir = env::var_os("YUKIDESK_PROFILE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("YukiDesk")
        });
    let p = dir.join("YukiDesk.log");
    let rotate = p.metadata().is_ok_and(|m| m.len() > 1048576);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!rotate)
        .truncate(rotate)
        .open(p)
    {
        let _ = writeln!(f, "{:?} {err}", std::time::SystemTime::now());
    }
}
fn main() {
    std::panic::set_hook(Box::new(|info| log(info)));
    match env::args().nth(1).as_deref() {
        Some("--temperature-session") => {
            metrics::run_temp_slave();
            return;
        }
        // 旧计划任务仍可能尝试调用这个入口。新版本按会话授权。
        Some("--tempslave") => return,
        _ => {}
    }
    let profile = env::var_os("YUKIDESK_PROFILE").is_some();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let name = if profile {
            w!("YukiDesk_Native_Test")
        } else {
            w!("YukiDesk_SingleInstance_Mutex")
        };
        let Ok(mutex) = CreateMutexW(None, false, name) else {
            return;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(old) = FindWindowW(w!("YukiDesk.Native.3"), w!("YukiDesk")) {
                let _ = PostMessageW(Some(old), TRIGGER, WPARAM(0), LPARAM(0));
            } else {
                os::notice(HWND::default(), "YukiDesk 已在运行，请从托盘打开设置。")
            }
            let _ = CloseHandle(mutex);
            return;
        }
        if OleInitialize(None).is_err() {
            return;
        }
        let result = run();
        if let Err(e) = result {
            log(&e);
            os::notice(HWND::default(), &format!("YukiDesk 未能启动。\n{e}"))
        }
        OleUninitialize();
        let _ = CloseHandle(mutex);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let store = Store::load()?;
        let h = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("YukiDesk.Native.3");
        let icon =
            LoadIconW(Some(h), PCWSTR(1 as _)).or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: h,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(windows_core::Error::from_thread().into());
        }
        let window = |title, flags| {
            CreateWindowExW(
                WS_EX_LAYERED | flags,
                class,
                title,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(h),
                None,
            )
        };
        let bar = window(w!("YukiDesk"), WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)?;
        let panel = window(w!("YukiDesk · 面板"), WS_EX_TOOLWINDOW | WS_EX_TOPMOST)?;
        let prefs = window(w!("YukiDesk · 设置"), WS_EX_APPWINDOW)?;
        let menu = window(
            w!("YukiDesk · 文件操作"),
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        )?;
        // 分层窗口自行控制透明度，避免系统窗口过渡叠加。
        {
            use windows::Win32::Graphics::Dwm::{
                DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute,
            };
            let disable = 1i32;
            for hwnd in [panel, prefs, menu] {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_TRANSITIONS_FORCEDISABLED,
                    (&raw const disable).cast(),
                    4,
                );
            }
        }
        let mut app = App::new(store, icon, bar, panel, prefs, menu)?;
        let smoke = app.store.isolated && env::args().any(|s| s == "--smoke");
        app.changed(false);
        if smoke {
            return diagnostics::smoke(&mut app);
        }
        os::tray(bar, icon, NIM_ADD, "");
        let _ = ShowWindow(bar, SW_SHOWNOACTIVATE);
        app.pin();
        let first = !app.store.dir.join("setup-wizard-seen").exists();
        if first || env::args().any(|a| a == "--setup-wizard") {
            app.show_settings(true)
        } else if env::args().any(|a| a == "--settings") {
            app.show_settings(false)
        }
        APP.with(|slot| slot.replace(Some(app)));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == DRAG {
                let _ = ReleaseCapture();
                SendMessageW(
                    prefs,
                    WM_NCLBUTTONDOWN,
                    Some(WPARAM(HTCAPTION as _)),
                    Some(msg.lParam),
                );
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|slot| {
            slot.take();
        });
        for hwnd in [menu, panel, prefs, bar] {
            let _ = DestroyWindow(hwnd);
        }
        Ok(())
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let (handled, drag) = APP.with(|slot| {
        let Ok(mut borrow) = slot.try_borrow_mut() else {
            // 文件选择和 Shell 命令可能进入内层消息循环，等当前操作返回再关闭。
            return (msg == WM_CLOSE, None);
        };
        let Some(app) = borrow.as_mut() else {
            return (false, None);
        };
        let handled = app.event(hwnd, msg, w, l);
        (handled, app.file.as_mut().and_then(files::Panel::take_drag))
    });
    // OLE 拖放有独立消息循环，释放 App 借用后再开始，以便处理投放反馈和悬停。
    if let Some(drag) = drag {
        drag.run();
    }
    if handled {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }
}
struct App {
    store: Store,
    s: Value,
    icon: HICON,
    bar: HWND,
    panel: HWND,
    prefs: HWND,
    flyout: flyout::Layer,
    canvas: Canvas,
    popup: Option<Canvas>,
    view: Option<Canvas>,
    prefs_motion: Option<window_motion::WindowMotion>,
    hover_since: Option<Instant>,
    panel_dirty: bool,
    backdrop_since: Option<Instant>,
    ui: settings::Settings,
    target: files::DropTarget,
    panel_target: files::DropTarget,
    folders: Vec<String>,
    preloader: files::Preloader,
    listing: Option<Receiver<Vec<String>>>,
    pills: Vec<Pill>,
    overflow: Vec<Pill>,
    hover: Option<usize>,
    opened: Option<Pill>,
    quick: Option<quick::Sheet>,
    file: Option<files::Panel>,
    music: Option<audio::Panel>,
    audio: audio::Audio,
    metrics: metrics::Metrics,
    clock: clock::Clock,
    glass: glass::Glass,
    pg: glass::Glass,
    jobs: jobs::Jobs,
    launches: launch::Launches,
    scene: String,
    front: String,
    screen: RECT,
    point: POINT,
    reveal: Option<Instant>,
    edge: Option<Instant>,
    outside: Option<Instant>,
    panel_time: Instant,
    last: Instant,
    rare: Instant,
    open_time: Instant,
    awake: Option<Instant>,
    animating: bool,
    taskbar: u32,
    interval: u32,
    reserved: bool,
    hidden: bool,
    covered: bool,
    dirty: bool,
    save_later: bool,
    save_retry: Option<Instant>,
}
impl Drop for App {
    fn drop(&mut self) {
        os::reserve(self.bar, &mut self.reserved, 0);
        if self.awake.is_some() {
            os::awake(false);
        }
        os::tray(self.bar, self.icon, NIM_DELETE, "");
        if self.save_later
            && let Err(e) = self.store.save()
        {
            log(e);
        }
    }
}
impl App {
    fn new(
        store: Store,
        icon: HICON,
        bar: HWND,
        panel: HWND,
        prefs: HWND,
        menu: HWND,
    ) -> windows_core::Result<Self> {
        let s = store.s.clone();
        let now = Instant::now();
        let mut clock = clock::Clock::default();
        clock.hwnd = panel;
        Ok(Self {
            store,
            s,
            icon,
            bar,
            panel,
            prefs,
            flyout: flyout::Layer::new(menu),
            canvas: Canvas::new(1, 1, 1.)?,
            popup: None,
            view: None,
            prefs_motion: None,
            hover_since: None,
            panel_dirty: false,
            backdrop_since: None,
            ui: Default::default(),
            target: files::DropTarget::register(bar)?,
            panel_target: files::DropTarget::register(panel)?,
            folders: vec![],
            preloader: files::Preloader::default(),
            listing: None,
            pills: vec![],
            overflow: vec![],
            hover: None,
            opened: None,
            quick: None,
            file: None,
            music: None,
            audio: audio::Audio::start(),
            metrics: metrics::Metrics::with_enabled(false, false, false, false, false),
            clock,
            glass: Default::default(),
            pg: Default::default(),
            jobs: Default::default(),
            launches: Default::default(),
            scene: String::new(),
            front: String::new(),
            screen: os::primary(),
            point: POINT::default(),
            reveal: None,
            edge: None,
            outside: None,
            panel_time: now,
            last: now,
            rare: now,
            open_time: now,
            awake: None,
            animating: false,
            taskbar: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            interval: 0,
            reserved: false,
            hidden: false,
            covered: false,
            dirty: true,
            save_later: false,
            save_retry: None,
        })
    }
    fn preload_icons(&mut self) {
        if self.hidden || !self.s.yes("ShowFolders") || self.folders.is_empty() {
            self.preloader.cancel();
            return;
        }
        let available = (self.screen.bottom - self.screen.top) as f32 / self.canvas.dpi;
        self.preloader
            .request(&self.folders, &self.store.s, available);
    }
    fn list(&mut self) {
        if self.listing.is_some() {
            return;
        }
        let s = json!({"StorageRoot":self.s["StorageRoot"],"Folders":self.s["Folders"],"LinkedFolders":self.s["LinkedFolders"]});
        let (tx, rx) = mpsc::channel();
        self.listing = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(files::folders(&s));
        });
    }
    fn poll_folders(&mut self, now: Instant) {
        if let Some(rx) = &self.listing
            && let Ok(v) = rx.try_recv()
        {
            self.listing = None;
            if v != self.folders {
                self.folders = v;
                self.preload_icons();
                self.dirty = true;
                self.draw_settings()
            }
        }
        self.preloader.poll(now);
    }
    fn save(&mut self) {
        match self.store.save() {
            Ok(()) => {
                self.save_later = false;
                self.save_retry = None;
            }
            Err(e) => {
                self.save_later = true;
                let first_failure = self.save_retry.is_none();
                self.save_retry = Some(Instant::now() + ms(10_000));
                log(&e);
                if first_failure {
                    os::notice(self.prefs, &format!("暂时无法保存设置，稍后会重试。\n{e}"));
                }
            }
        }
    }
    fn changed(&mut self, save: bool) {
        if save {
            config::normalize(&mut self.store.s, &self.store.root);
            // 合并连续点击的保存，避免每次点击都同步刷两次磁盘。
            if self.store.isolated {
                self.save()
            } else {
                self.save_later = true
            }
        }
        let folders_changed = ["StorageRoot", "Folders", "LinkedFolders"]
            .iter()
            .any(|k| self.s[*k] != self.store.s[*k]);
        if folders_changed {
            self.listing = None;
            self.folders.clear();
        }
        let old = std::mem::replace(&mut self.s, self.store.s.clone());
        if !self.scene.is_empty()
            && let Some(p) = self
                .store
                .s
                .items("DesktopPresets")
                .iter()
                .find(|v| v.str("Name") == self.scene)
        {
            config::apply(&mut self.s, &p["Values"]);
            config::normalize(&mut self.s, &self.store.root);
        }
        self.dirty = true;
        self.close_panel();
        let initial = self.interval == 0;
        let changed = |keys: &[&str]| initial || keys.iter().any(|k| old[*k] != self.s[*k]);
        let resize = changed(&["Scale", "ReserveDesktopSpace", "DesktopSpaceHeight"]);
        let hotkeys = changed(&[
            "RevealWithHotkey",
            "RevealHotkeyModifiers",
            "RevealHotkeyKey",
            "FolderShortcuts",
        ]);
        if initial || folders_changed {
            self.list()
        }
        self.configure();
        if hotkeys && !os::hotkeys(self.bar, &self.s, !self.store.isolated) {
            os::tray(
                self.bar,
                self.icon,
                NIM_MODIFY,
                "部分热键已被占用，请在设置中更换组合键。",
            )
        }
        if self.s.num("PillMaterial") < 3 && old.num("PillMaterial") >= 3 {
            self.glass = Default::default();
            unsafe {
                let _ = SetWindowDisplayAffinity(self.bar, WDA_NONE);
            }
        }
        if resize {
            self.resize()
        }
        if folders_changed || old["ShowFolders"] != self.s["ShowFolders"] {
            self.preload_icons();
        }
        self.render_bar();
        self.draw_settings();
        self.schedule()
    }
    fn configure(&mut self) {
        let s = &self.s;
        let on = !self.hidden && !self.covered;
        if !on {
            self.glass = Default::default();
            if !self.panel_open() {
                self.popup = None;
                self.pg = Default::default();
                self.hover_since = None;
                self.panel_dirty = false;
            }
        }
        self.metrics.configure(
            on && s.yes("ShowMonitorCpu"),
            on && s.yes("ShowMonitorGpu"),
            on && s.yes("ShowMonitorMemory"),
            on && s.yes("ShowMonitorNetwork"),
            on && s.yes("ShowBattery"),
        );
        self.audio.configure(
            on && s.yes("ShowVolume"),
            (on || self.view.is_some()) && s.yes("ShowMusic"),
            on && s.yes("ShowSpectrum"),
            s.str("PreferredMediaSource"),
        );
    }
    fn resize(&mut self) {
        unsafe {
            let r = self.screen;
            let w = r.right - r.left;
            if os::bounds(self.bar).left != r.left || os::bounds(self.bar).top != r.top {
                let _ = SetWindowPos(
                    self.bar,
                    None,
                    r.left,
                    r.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let dpi = GetDpiForWindow(self.bar) as f32 / 96. * self.s.dec("Scale");
            let h = (46. * dpi).round() as i32;
            if self.canvas.dib.size != (SIZE { cx: w, cy: h }) || self.canvas.dpi != dpi {
                match Canvas::new(w, h, dpi) {
                    Ok(c) => self.canvas = c,
                    Err(e) => log(e),
                }
            }
            let height = if !self.hidden
                && !self.store.isolated
                && self.s.yes("ReserveDesktopSpace")
                && self.screen == os::primary()
            {
                (self.s.num("DesktopSpaceHeight") as f32 * dpi) as i32
            } else {
                0
            };
            os::reserve(self.bar, &mut self.reserved, height);
        }
    }
    fn pin(&self) {
        platform::pin(self.bar, self.reveal.is_some());
    }
    fn show_bar(&mut self, show: bool) {
        unsafe {
            let visibility_changed = self.hidden == show;
            self.hidden = !show;
            self.covered = false;
            self.close_panel();
            if !show {
                self.reveal = None;
                self.screen = os::primary();
            }
            self.configure();
            self.resize();
            if visibility_changed {
                self.preload_icons();
            }
            if show {
                self.render_bar()
            }
            let _ = ShowWindow(self.bar, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            self.pin();
            self.schedule();
        }
    }
    fn reveal(&mut self, shortcut: i32) {
        self.reveal = Some(Instant::now() + ms(self.s.num("RevealDurationSeconds") as u64 * 1000));
        self.screen = os::reveal_screen(&self.s);
        self.show_bar(true);
        if (0..3).contains(&shortcut)
            && let Some(path) = self.s["FolderShortcuts"][shortcut as usize].as_str()
            && let Some(item) = self
                .pills
                .iter()
                .chain(&self.overflow)
                .find(|v| v.id == "folders" && v.path.eq_ignore_ascii_case(path))
                .cloned()
                .or_else(|| {
                    let path = self.folders.iter().find(|p| p.eq_ignore_ascii_case(path))?;
                    let name = std::path::Path::new(path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(path);
                    Some(Pill {
                        id: "folders",
                        name: name.into(),
                        path: path.clone(),
                        ..Default::default()
                    })
                })
        {
            self.show_panel(item);
        }
    }
    fn render_bar(&mut self) {
        if self.hidden {
            return;
        }
        let c = &self.canvas;
        let a = self.audio.bar_snapshot();
        let m = self.metrics.snapshot();
        let (pills, overflow) = bar::arrange(
            bar::build(c, &self.s, &self.folders, &a, &m, &self.clock),
            c.w,
        );
        if self.dirty
            || !pills
                .iter()
                .map(|p| (&p.path, p.x, p.width))
                .eq(self.pills.iter().map(|p| (&p.path, p.x, p.width)))
        {
            self.target.update(
                pills
                    .iter()
                    .filter(|v| matches!(v.id, "folders" | "recycle"))
                    .map(|v| (v.zone_rect(c.dpi), v.path.clone()))
                    .collect(),
                self.s.yes("CopyOnFolderDrop"),
            );
        }
        self.pills = pills;
        self.overflow = overflow;
        self.dirty = false;
        c.start();
        bar::paint(c, &self.s, &self.glass, &self.pills, self.hover, &a);
        panels::feedback(c, &self.target);
        let point = POINT {
            x: self.screen.left,
            y: self.screen.top,
        };
        if let Err(e) = c.end().and_then(|_| c.present(self.bar, point, 255)) {
            log(e)
        }
    }
    fn schedule(&mut self) {
        let shown = !self.hidden && !self.covered;
        let mut dt = if self.s.yes("RevealOnTopEdge")
            || self.reveal.is_some()
            || self.listing.is_some()
            || self.preloader.pending()
            || (self.ui.search || self.ui.editor.is_some()) && self.view.is_some()
        {
            95
        } else {
            500
        };
        if shown {
            if self.panel_open() || self.edge.is_some() || self.hover.is_some() {
                dt = dt.min(50);
            }
            if self.s.num("PillMaterial") >= 3 {
                let hz = match self.s.num("GlassMaxFps") {
                    0 => 48,
                    v => v.max(1),
                };
                dt = dt.min((1000 / hz).max(10) as u32);
            }
            if self.s.yes("ShowSpectrum") {
                dt = dt.min(self.audio.spectrum_interval().unwrap_or(95));
            }
            if bar::music_frame() {
                dt = dt.min(24)
            }
        }
        if self.launches.pending() {
            dt = dt.min(95);
        }
        // Windows 的 SetTimer 在 15.6 ms 时钟上会把 16 ms 取整到两个时钟周期。
        if self.animating
            || self.flyout.animating
            || self.file.as_ref().is_some_and(files::Panel::scrolling)
            || self.hover_since.is_some()
            || self.panel_dirty
            || self.prefs_motion.is_some()
            || self.view.is_some() && self.ui.animating()
        {
            dt = 10
        }
        if dt != self.interval {
            self.interval = dt;
            unsafe {
                SetTimer(Some(self.bar), TIME, dt, None);
            }
        }
    }
    fn tick(&mut self) {
        self.poll_launches();
        let now = Instant::now();
        let second = now.duration_since(self.last) >= ms(980);
        let p = os::cursor();
        if second {
            self.last = now;
            if self.clock.tick(&mut self.store.s) {
                self.s["FocusToday"] = self.store.s["FocusToday"].clone();
                self.save();
                os::tray(
                    self.bar,
                    self.icon,
                    NIM_MODIFY,
                    "倒计时已结束，打开时钟查看或开始下一轮。",
                )
            }
            if self.save_later
                && self.save_retry.is_none_or(|retry| now >= retry)
                && !self.ui.animating()
                && self.prefs_motion.is_none()
                && !self.animating
            {
                self.save()
            }
            if self.awake.is_some_and(|t| now >= t) {
                os::awake(false);
                self.awake = None;
            }
            if let Some(note) = self.jobs.poll(
                !self.store.isolated && self.s.yes("AutoCheckUpdate"),
                self.s.yes("AutoUpdate"),
            ) {
                os::tray(self.bar, self.icon, NIM_MODIFY, &note)
            }
            if self.jobs.should_exit() {
                unsafe { PostQuitMessage(0) }
                return;
            }
            if self.view.is_some()
                && (self.ui.status != self.jobs.status || self.ui.note != self.jobs.note)
            {
                self.draw_settings()
            }
            if !self.scene.is_empty()
                || !self.s.items("AppScenes").is_empty()
                || !self.s.items("EdgeExcludedApps").is_empty()
            {
                self.front = os::foreground();
                if self.view.is_none() && !self.panel_open() {
                    let name = self
                        .store
                        .s
                        .items("AppScenes")
                        .iter()
                        .find(|v| v.str("Program").eq_ignore_ascii_case(&self.front))
                        .map_or("", |v| v.str("Preset"));
                    if name != self.scene {
                        self.scene = name.into();
                        self.changed(false);
                    }
                }
            }
            if now.duration_since(self.rare) >= ms(3000) {
                self.rare = now;
                self.list();
                if !self.hidden {
                    self.pin();
                }
            }
        }
        self.poll_folders(now);
        if self.view.is_some() && (self.prefs_motion.is_some() || self.ui.needs_frame()) {
            self.animate_settings()
        }
        if self.flyout.animating {
            self.step_file_menu(now);
        }
        // 托盘卡片不依赖顶栏的可见性。
        if self.quick.is_some() && (self.hidden || self.covered) {
            self.poll_panel(now)
        }
        if !self.hidden {
            if self.s.yes("RevealOnTopEdge")
                && self.quick.is_none()
                && self.reveal.is_none()
                && {
                    let screen = os::reveal_screen(&self.s);
                    p.y == screen.top && os::contains(screen, p)
                }
                && !self.s.items("EdgeExcludedApps").iter().any(|a| {
                    a.as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&self.front))
                })
            {
                if now.duration_since(*self.edge.get_or_insert(now))
                    >= ms(self.s.num("RevealEdgeDwellMs") as _)
                {
                    self.reveal(-1);
                    self.reveal = Some(now + ms(400));
                }
            } else {
                self.edge = None
            }
            if self.reveal.is_some_and(|t| now >= t)
                && !os::contains(os::bounds(self.bar), p)
                && !self.panel_open()
            {
                self.reveal = None;
                self.screen = os::primary();
                self.resize();
                self.pin();
                self.dirty = true
            }
            if second {
                let hidden = self.s.yes("EcoWhenCovered")
                    && !self.panel_open()
                    && self.reveal.is_none()
                    && platform::covered(self.bar);
                if hidden != self.covered {
                    self.covered = hidden;
                    self.configure();
                    self.dirty = true
                }
            }
            if !self.covered {
                self.poll_panel(now);
                let gl = self.s.num("PillMaterial") >= 3
                    && self.glass.sample(
                        self.bar,
                        POINT {
                            x: self.screen.left,
                            y: self.screen.top,
                        },
                        &self.canvas,
                        &self.s,
                        false,
                    );
                let loud = self.s.yes("ShowSpectrum") && self.audio.spectrum_frame();
                if self.dirty || second || gl || loud || bar::music_frame() {
                    self.render_bar()
                }
            }
        }
        self.schedule()
    }
    fn event(&mut self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        unsafe {
            if msg == WM_PAINT {
                let _ = ValidateRect(Some(hwnd), None);
                if hwnd == self.panel && self.panel_open() {
                    self.panel_dirty = true;
                    self.schedule()
                }
                return true;
            }
            if msg == self.taskbar && hwnd == self.bar {
                os::tray(self.bar, self.icon, NIM_ADD, "");
                self.reserved = false;
                self.resize();
                return true;
            }
            if hwnd == self.flyout.hwnd {
                if msg == WM_CLOSE {
                    if self.flyout.canvas.is_some() {
                        self.panel_event(WM_CANCELMODE, w, l);
                    }
                    return true;
                }
                return self.flyout.canvas.is_some() && self.panel_event(msg, w, l);
            }
            if msg == WM_CLOSE {
                if hwnd == self.prefs {
                    self.hide_settings()
                } else if hwnd == self.panel && self.quick.is_some() {
                    self.dismiss_quick()
                } else if hwnd == self.panel && self.flyout.canvas.is_some() {
                    self.panel_event(WM_CANCELMODE, w, l);
                } else if hwnd == self.panel {
                    self.close_panel()
                } else {
                    PostQuitMessage(0)
                }
                return true;
            }
            if hwnd == self.prefs {
                return self.setting_event(msg, w, l);
            }
            if hwnd == self.panel {
                return self.panel_event(msg, w, l);
            }
            match msg {
                WM_TIMER if w.0 == TIME => self.tick(),
                WM_HOTKEY => self.reveal(w.0 as i32 - 10),
                TRIGGER => self.show_settings(false),
                os::TRAY => match l.0 as u32 {
                    WM_LBUTTONUP => self.show_settings(false),
                    WM_RBUTTONUP => self.tray_menu(),
                    _ => {}
                },
                WM_DISPLAYCHANGE | WM_DPICHANGED => {
                    self.close_panel();
                    self.screen = os::primary();
                    self.resize();
                    self.render_bar()
                }
                WM_SETTINGCHANGE => {
                    self.draw_settings();
                    self.dirty = true;
                }
                os::SPACE if w.0 == ABN_POSCHANGED as usize => self.resize(),
                WM_MOUSEMOVE
                | WM_LBUTTONUP
                | WM_RBUTTONUP
                | WM_MOUSEWHEEL
                | WM_LBUTTONDBLCLK
                | files::WM_DRAG
                | files::WM_CHANGED => self.bar_event(msg, w),
                _ => return false,
            }
            true
        }
    }
    fn tray_menu(&mut self) {
        self.show_quick(quick::Sheet::tray(self.hidden), None);
    }
}
