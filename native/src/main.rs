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
mod glass;
mod jobs;
mod manage;
mod metrics;
mod os;
mod panels;
mod platform;
mod settings;
mod updater;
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
    let p = dir.join("native.log");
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
    if env::args().any(|s| s == "--tempslave") {
        metrics::run_temp_slave();
        return;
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
                os::notice(
                    HWND::default(),
                    "YukiDesk 已在运行。请从托盘退出旧版后再打开原生版。",
                )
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
        let mut app = App::new(store, icon, bar, panel, prefs)?;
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
        for hwnd in [panel, prefs, bar] {
            let _ = DestroyWindow(hwnd);
        }
        Ok(())
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let handled = APP.with(|slot| {
        let Ok(mut borrow) = slot.try_borrow_mut() else {
            // Shell 菜单、文件选择和 OLE 拖放都有内层消息循环，禁止重入销毁窗口。
            return msg == WM_CLOSE;
        };
        borrow.as_mut().is_some_and(|a| a.event(hwnd, msg, w, l))
    });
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
    canvas: Canvas,
    popup: Option<Canvas>,
    view: Option<Canvas>,
    previous: Option<Vec<u8>>,
    ui: settings::Settings,
    target: files::DropTarget,
    panel_target: files::DropTarget,
    folders: Vec<String>,
    listing: Option<Receiver<Vec<String>>>,
    pills: Vec<Pill>,
    overflow: Vec<Pill>,
    hover: Option<usize>,
    opened: Option<Pill>,
    file: Option<files::Panel>,
    music: Option<audio::Panel>,
    audio: audio::Audio,
    metrics: metrics::Metrics,
    clock: clock::Clock,
    glass: glass::Glass,
    pg: glass::Glass,
    jobs: jobs::Jobs,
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
}
impl Drop for App {
    fn drop(&mut self) {
        os::reserve(self.bar, &mut self.reserved, 0);
        if self.awake.is_some() {
            os::awake(false);
        }
        os::tray(self.bar, self.icon, NIM_DELETE, "");
        if self.save_later {
            let _ = self.store.save();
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
            canvas: Canvas::new(1, 1, 1.)?,
            popup: None,
            view: None,
            previous: None,
            ui: Default::default(),
            target: files::DropTarget::register(bar)?,
            panel_target: files::DropTarget::register(panel)?,
            folders: vec![],
            listing: None,
            pills: vec![],
            overflow: vec![],
            hover: None,
            opened: None,
            file: None,
            music: None,
            audio: audio::Audio::start(),
            metrics: metrics::Metrics::with_enabled(false, false, false, false, false),
            clock,
            glass: Default::default(),
            pg: Default::default(),
            jobs: Default::default(),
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
        })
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
    fn save(&mut self) {
        self.save_later = false;
        if let Err(e) = self.store.save() {
            os::notice(self.prefs, &format!("无法保存设置。\n{e}"))
        }
    }
    fn changed(&mut self, save: bool) {
        if save {
            config::normalize(&mut self.store.s, &self.store.root);
            self.save()
        }
        if ["StorageRoot", "Folders", "LinkedFolders"]
            .iter()
            .any(|k| self.s[*k] != self.store.s[*k])
        {
            self.listing = None;
            self.folders.clear();
        }
        self.s = self.store.s.clone();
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
        self.list();
        self.configure();
        if !os::hotkeys(self.bar, &self.s, !self.store.isolated) {
            os::tray(
                self.bar,
                self.icon,
                NIM_MODIFY,
                "部分热键已被占用，请在设置中更换组合键。",
            )
        }
        if self.s.num("PillMaterial") < 3 {
            self.glass = Default::default();
            unsafe {
                let _ = SetWindowDisplayAffinity(self.bar, WDA_NONE);
            }
        }
        self.resize();
        self.render_bar();
        self.draw_settings();
        self.schedule()
    }
    fn configure(&mut self) {
        let s = &self.s;
        let on = !self.hidden && !self.covered;
        if !on {
            self.glass = Default::default();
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
            self.hidden = !show;
            self.covered = false;
            self.close_panel();
            if !show {
                self.reveal = None;
                self.screen = os::primary();
            }
            self.configure();
            self.resize();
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
        {
            self.show_panel(item);
        }
    }
    fn render_bar(&mut self) {
        if self.hidden {
            return;
        }
        let c = &self.canvas;
        let a = self.audio.snapshot();
        let m = self.metrics.snapshot();
        let (pills, overflow) =
            bar::arrange(bar::build(&self.s, &self.folders, &a, &m, &self.clock), c.w);
        if pills != self.pills || self.dirty {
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
        let audio = self.s.yes("ShowSpectrum") && self.audio.audible();
        let dynamic = audio || bar::music_frame();
        let glass = self.s.num("PillMaterial") >= 3;
        let dt = if self.animating || self.ui.anim.is_some() {
            16
        } else if !self.hidden && !self.covered && (dynamic || glass) {
            let mut interval = if dynamic { 33 } else { 100 };
            if glass {
                let hz = match self.s.num("GlassMaxFps") {
                    0 => 48,
                    v => v.max(1),
                };
                interval = interval.min((1000 / hz).max(10) as u32);
            }
            interval
        } else if self.opened.is_some() || self.edge.is_some() || self.hover.is_some() {
            64
        } else if self.s.yes("RevealOnTopEdge") || self.reveal.is_some() || self.listing.is_some() {
            95
        } else {
            500
        };
        if dt != self.interval {
            self.interval = dt;
            unsafe {
                SetTimer(Some(self.bar), TIME, dt, None);
            }
        }
    }
    fn tick(&mut self) {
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
            if self.save_later {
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
            if self.s.items("AppScenes").len() + self.s.items("EdgeExcludedApps").len() > 0 {
                self.front = os::foreground();
                if self.view.is_none() && self.opened.is_none() {
                    let name = self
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
        if let Some(rx) = &self.listing
            && let Ok(v) = rx.try_recv()
        {
            self.listing = None;
            if v != self.folders {
                self.folders = v;
                if self.s.yes("ShowFolders") && !self.hidden {
                    files::preload(&self.folders);
                }
                self.dirty = true;
                self.draw_settings()
            }
        }
        if self.view.is_some() && self.ui.anim.is_some() {
            self.draw_settings()
        }
        if !self.hidden {
            if self.s.yes("RevealOnTopEdge")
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
                && self.opened.is_none()
            {
                self.reveal = None;
                self.screen = os::primary();
                self.resize();
                self.pin();
                self.dirty = true
            }
            if second {
                let hidden = self.s.yes("EcoWhenCovered")
                    && self.opened.is_none()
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
                let loud =
                    self.s.yes("ShowSpectrum") && self.interval <= 33 && self.audio.audible();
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
                if hwnd == self.panel {
                    self.draw_panel()
                }
                return true;
            }
            if msg == self.taskbar && hwnd == self.bar {
                os::tray(self.bar, self.icon, NIM_ADD, "");
                self.reserved = false;
                self.resize();
                return true;
            }
            if msg == WM_CLOSE {
                if hwnd == self.prefs {
                    self.hide_settings()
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
        unsafe {
            match os::menu(
                self.bar,
                &[
                    "打开设置",
                    if self.hidden {
                        "显示顶栏"
                    } else {
                        "隐藏顶栏"
                    },
                    "设置向导",
                    "打开数据目录",
                    "",
                    "退出",
                ],
            ) {
                1 => self.show_settings(false),
                2 => self.show_bar(self.hidden),
                3 => self.show_settings(true),
                4 => os::open(&self.store.dir.to_string_lossy()),
                6 => PostQuitMessage(0),
                _ => {}
            }
        }
    }
}
