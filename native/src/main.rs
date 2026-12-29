#![windows_subsystem = "windows"]
#![recursion_limit = "256"]
mod actions;
mod audio;
mod bar;
mod clipboard;
mod clock;
mod config;
mod diagnostics;
mod dialog;
mod draw;
mod files;
mod flyout;
mod glass;
mod jobs;
mod launch;
mod manage;
mod metrics;
mod modules;
mod multibar;
mod os;
mod panels;
mod platform;
mod quick;
mod render_gpu;
mod scenes;
mod settings;
mod shelf;
mod spotlight;
mod updater;
mod window_motion;
use bar::Pill;
use config::{Pref, Store};
use draw::Canvas;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            Ole::*,
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Threading::*,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};
thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    // 独立于 APP 的 DComp 命中区域缓存：即使在 poll_panel() 调用 WindowFromPoint(p) 或
    // 模态对话框内层消息循环持有 APP borrow_mut 期间，WM_NCHITTEST 也能零阻塞精确返回
    // 胶囊=HTCLIENT / 透明空白区=HTTRANSPARENT，既根治悬停闪烁又杜绝顶部隐形点击墙。
    static HIT_CACHE: RefCell<Vec<BarHitZone>> = const { RefCell::new(Vec::new()) };
}
#[derive(Clone, Debug)]
struct BarHitZone {
    hwnd: isize,
    enabled: bool,
    opaque_all: bool,
    screen: RECT,
    dpi: f32,
    bar_h: f32,
    pills: Vec<(f32, f32)>,
    islands: Vec<(f32, f32, f32, f32)>,
}
fn bar_hit_test(zones: &[BarHitZone], hwnd: HWND, l: LPARAM) -> Option<isize> {
    let raw = hwnd.0 as isize;
    let zone = zones.iter().find(|z| z.hwnd == raw)?;
    if !zone.enabled {
        return Some(HTTRANSPARENT as isize);
    }
    if zone.opaque_all {
        return Some(HTCLIENT as isize);
    }
    let pt_x = (l.0 & 0xFFFF) as i16 as i32;
    let pt_y = ((l.0 >> 16) & 0xFFFF) as i16 as i32;
    let dpi = zone.dpi.max(0.25);
    let x = (pt_x - zone.screen.left) as f32 / dpi;
    let y = (pt_y - zone.screen.top) as f32 / dpi;
    let in_pill = y >= 2.0
        && y <= (zone.bar_h - 2.0).max(20.0)
        && zone.pills.iter().any(|&(px, pw)| x >= px && x < px + pw);
    let in_island = !in_pill
        && zone
            .islands
            .iter()
            .any(|&(ix, iy, iw, ih)| x >= ix && x < ix + iw && y >= iy && y < iy + ih);
    Some(if in_pill || in_island {
        HTCLIENT as isize
    } else {
        HTTRANSPARENT as isize
    })
}
const TIME: usize = 1;
const TRIGGER: u32 = WM_APP + 4;
const DRAG: u32 = WM_APP + 5;
pub const WM_WAKE: u32 = WM_APP + 6;
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}
fn apply_canvas_theme(c: &mut Canvas, s: &Value) {
    let mode = s.num("SettingsThemeMode");
    let preset = s.num("ThemePreset");
    dialog::sync_theme(mode, preset);
    let dark = os::dark(mode);
    let dynamic_accent = match s.num("AccentSource") {
        1 => os::system_accent_color(),
        2 => glass::wallpaper_dominant_color(),
        _ => None,
    };
    c.apply_theme_params(dark, preset, dynamic_accent, s.str("UiFontFamily"));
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
        .or_else(config::detect_portable)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env::var_os("APPDATA").unwrap_or_default()).join("YukiDesk")
        });
    let _ = fs::create_dir_all(&dir);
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
        Some("--file-preview") => {
            if let (Some(inp), Some(out)) = (env::args().nth(2), env::args().nth(3)) {
                unsafe {
                    use windows::Win32::System::Diagnostics::Debug::{
                        SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
                    };
                    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
                    let ole_ok = OleInitialize(None).is_ok();
                    files::quicklook::run_preview_worker(&inp, &out);
                    if ole_ok {
                        OleUninitialize();
                    }
                }
            }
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
            let _ = CloseHandle(mutex);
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
    // 保证所有线程局部 Direct2D/DirectWrite COM 工厂在 OleUninitialize 前显式释放。
    struct DrawGuard;
    impl Drop for DrawGuard {
        fn drop(&mut self) {
            render_gpu::shutdown();
            draw::shutdown();
        }
    }
    let _draw_guard = DrawGuard;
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
        let use_dcomp_bar =
            !store.isolated && store.s.yes("GpuAccel") && render_gpu::dcomp_ready();
        let bar = CreateWindowExW(
            if use_dcomp_bar {
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
            } else {
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
            },
            class,
            w!("YukiDesk"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(h),
            None,
        )?;
        let panel = window(w!("YukiDesk · 面板"), WS_EX_TOOLWINDOW | WS_EX_TOPMOST)?;
        let prefs = window(w!("YukiDesk · 设置"), WS_EX_APPWINDOW)?;
        let menu = window(
            w!("YukiDesk · 文件操作"),
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        )?;
        let spot = window(w!("YukiDesk · Spotlight"), WS_EX_TOOLWINDOW | WS_EX_TOPMOST)?;
        let ql = window(w!("YukiDesk · QuickLook"), WS_EX_TOOLWINDOW | WS_EX_TOPMOST)?;
        // 分层窗口自行控制透明度，避免系统窗口过渡叠加。
        {
            use windows::Win32::Graphics::Dwm::{
                DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute,
            };
            let disable = 1i32;
            for hwnd in [panel, prefs, menu, spot, ql] {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_TRANSITIONS_FORCEDISABLED,
                    (&raw const disable).cast(),
                    4,
                );
            }
        }
        struct WindowClean([HWND; 6]);
        impl Drop for WindowClean {
            fn drop(&mut self) {
                APP.with(|slot| {
                    slot.take();
                });
                for hwnd in self.0 {
                    if !hwnd.is_invalid() {
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                }
            }
        }
        let _window_clean = WindowClean([ql, spot, menu, panel, prefs, bar]);
        let mut app = App::new(store, h, icon, bar, panel, prefs, menu, spot, ql, use_dcomp_bar)?;
        let smoke = app.store.isolated && env::args().any(|s| s == "--smoke");
        let bench = app.store.isolated && env::args().any(|s| s == "--bench");
        app.changed(false);
        if smoke {
            return diagnostics::smoke(&mut app);
        }
        if bench {
            return diagnostics::bench(&mut app);
        }
        if WTSRegisterSessionNotification(bar, NOTIFY_FOR_THIS_SESSION).is_ok() {
            app.wts_registered = true;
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
        Ok(())
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_NCHITTEST {
        let hit = HIT_CACHE.with(|cache| {
            let Ok(zones) = cache.try_borrow() else {
                return None;
            };
            bar_hit_test(&zones, hwnd, l)
        });
        if let Some(code) = hit {
            return LRESULT(code);
        }
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    const DEF_SCENE: u32 = 1 << 0;
    const DEF_DISPLAY: u32 = 1 << 1;
    const DEF_CLIPBOARD: u32 = 1 << 2;
    const DEF_TASKBAR: u32 = 1 << 3;
    const DEF_SETTING: u32 = 1 << 4;
    const DEF_UNLOCK: u32 = 1 << 5;
    thread_local! {
        static DEFERRED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    let (handled, drag) = APP.with(|slot| {
        let Ok(mut borrow) = slot.try_borrow_mut() else {
            // 模态对话框 / 文件选择器重入期间绝不静默丢弃边沿触发系统消息（尤其是 WM_WAKE(1) 避免 PENDING_SCENE_WAKE 永久卡死）。
            if msg == WM_WAKE && w.0 == 1 {
                scenes::ack_wake();
                DEFERRED.with(|d| d.set(d.get() | DEF_SCENE));
                return (true, None);
            }
            if msg == WM_DISPLAYCHANGE {
                DEFERRED.with(|d| d.set(d.get() | DEF_DISPLAY));
            } else if msg == 0x031D {
                DEFERRED.with(|d| d.set(d.get() | DEF_CLIPBOARD));
            } else if msg == WM_SETTINGCHANGE || msg == 0x0320 {
                DEFERRED.with(|d| d.set(d.get() | DEF_SETTING));
            } else if (msg == WM_WTSSESSION_CHANGE && w.0 == WTS_SESSION_UNLOCK as usize)
                || (msg == WM_POWERBROADCAST
                    && matches!(w.0 as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND))
            {
                DEFERRED.with(|d| d.set(d.get() | DEF_UNLOCK));
            } else if msg >= 0xC000 {
                DEFERRED.with(|d| d.set(d.get() | DEF_TASKBAR));
            }
            return (msg == WM_CLOSE, None);
        };
        let Some(app) = borrow.as_mut() else {
            return (false, None);
        };
        let handled = app.event(hwnd, msg, w, l);
        let deferred = DEFERRED.with(|d| d.replace(0));
        if deferred != 0 {
            if (deferred & DEF_SCENE) != 0 {
                app.eval_scenes();
            }
            if (deferred & DEF_CLIPBOARD) != 0 {
                app.clipboard.on_update();
            }
            if (deferred & DEF_SETTING) != 0 {
                os::invalidate_theme_cache();
                glass::notify_wallpaper_changed();
                app.dirty = true;
            }
            if (deferred & DEF_DISPLAY) != 0 {
                let _ = app.event(app.bar, WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));
            }
            if (deferred & DEF_UNLOCK) != 0 {
                let _ = app.event(
                    app.bar,
                    WM_WTSSESSION_CHANGE,
                    WPARAM(WTS_SESSION_UNLOCK as usize),
                    LPARAM(0),
                );
            }
            if (deferred & DEF_TASKBAR) != 0 && app.taskbar != 0 {
                let _ = app.event(app.bar, app.taskbar, WPARAM(0), LPARAM(0));
            }
        }
        let drag = app.file.as_mut().and_then(files::Panel::take_drag);
        if drag.is_some() {
            app.dragging_out = true;
            app.outside = None;
        }
        (handled, drag)
    });
    // OLE 拖放有独立消息循环，释放 App 借用后再开始，以便处理投放反馈和悬停。
    if let Some(drag) = drag {
        drag.run();
        APP.with(|slot| {
            if let Ok(mut borrow) = slot.try_borrow_mut()
                && let Some(app) = borrow.as_mut()
            {
                app.dragging_out = false;
                app.outside = None;
            }
        });
    }
    if handled {
        LRESULT(if msg == WM_XBUTTONUP { 1 } else { 0 })
    } else {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }
}
struct App {
    store: Store,
    s: Value,
    hinstance: HINSTANCE,
    icon: HICON,
    bar: HWND,
    panel: HWND,
    prefs: HWND,
    flyout: flyout::Layer,
    multi: multibar::MultiBar,
    registry: modules::ModuleRegistry,
    config_watcher: Option<config::ConfigWatcher>,
    clipboard: clipboard::ClipboardHistory,
    spotlight: spotlight::Spotlight,
    quicklook: files::quicklook::QuickLook,
    shelf: Option<shelf::ShelfPanel>,
    clip_panel: Option<clipboard::ClipboardPanel>,
    scene_hook: Option<scenes::ForegroundHook>,
    scene_hidden: bool,
    user_hidden: bool,
    revealed_secondary: Option<HWND>,
    music_bar: bar::MusicBarState,
    canvas: Canvas,
    use_dcomp_bar: bool,
    bar_dcomp: Option<render_gpu::DCompSurface>,
    dcomp_retry: Option<Instant>,
    popup: Option<Canvas>,
    view: Option<Canvas>,
    prefs_motion: Option<window_motion::WindowMotion>,
    panel_morph: Option<window_motion::PanelMorph>,
    panel_closing: Option<window_motion::WindowMotion>,
    hover_since: Option<(Instant, HWND)>,
    panel_dirty: bool,
    backdrop_since: Option<Instant>,
    ui: settings::Settings,
    target: files::DropTarget,
    panel_target: files::DropTarget,
    folders: Vec<String>,
    folders_loaded: bool,
    empty_root_missing: bool,
    root_watcher: Option<files::RootWatcher>,
    preloader: files::Preloader,
    listing: Option<Receiver<Vec<String>>>,
    pills: Vec<Pill>,
    overflow: Vec<Pill>,
    hover: Option<usize>,
    bar_pressed: Option<usize>,
    panel_choice_down: Option<usize>,
    opened: Option<Pill>,
    opened_screen: Option<RECT>,
    prev_foreground: HWND,
    showing_quick: bool,
    suppress_bar_up: bool,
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
    panel_screen: RECT,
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
    covered_since: Option<Instant>,
    bar_glass_slept: bool,
    all_covered_since: Option<Instant>,
    deep_slept: bool,
    session_locked: bool,
    suspended: bool,
    wts_registered: bool,
    dragging_out: bool,
    cpu_temp_alerted: bool,
    last_bar_hash: u64,
    last_panel_sig: u64,
    dirty: bool,
    save_later: bool,
    save_retry: Option<Instant>,
}
impl App {
    /// 进程退出或 Windows 关机/注销 (`WM_ENDSESSION`) 时立即刷盘待保存数据并释放系统级状态。
    fn persist_and_release_system(&mut self) {
        os::reserve(self.bar, &mut self.reserved, 0);
        for sb in &mut self.multi.bars {
            os::reserve_on(sb.hwnd, sb.screen, &mut sb.reserved, 0);
        }
        if self.awake.take().is_some() {
            os::awake(false);
        }
        if !self.store.isolated {
            self.clipboard.save_to(&self.store.dir);
            self.spotlight.save_frecency(&self.store.dir);
        }
        if self.save_later {
            self.save_later = false;
            if let Err(e) = self.store.save() {
                log(e);
            }
        }
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.persist_and_release_system();
        let _ = HIT_CACHE.try_with(|c| {
            if let Ok(mut zones) = c.try_borrow_mut() {
                zones.clear();
            }
        });
        // 先于 DrawGuard 销毁全部 DirectComposition 表面，保证 COM 逆序安全释放。
        self.bar_dcomp = None;
        self.multi.bars.clear();
        if self.wts_registered {
            unsafe {
                let _ = WTSUnRegisterSessionNotification(self.bar);
            }
        }
        os::tray(self.bar, self.icon, NIM_DELETE, "");
    }
}
impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        store: Store,
        hinstance: HINSTANCE,
        icon: HICON,
        bar: HWND,
        panel: HWND,
        prefs: HWND,
        menu: HWND,
        spot: HWND,
        ql: HWND,
        use_dcomp_bar: bool,
    ) -> windows_core::Result<Self> {
        let s = store.s.clone();
        let now = Instant::now();
        let mut clock = clock::Clock::default();
        clock.hwnd = panel;
        clock.sync_settings(&s);
        let mut audio = audio::Audio::start();
        audio.set_wake(bar);
        let mut registry = modules::ModuleRegistry::default();
        registry.set_wake(bar);
        glass::set_wallpaper_wake(bar);
        if !store.isolated {
            os::ensure_aumid_registered();
        }
        let config_watcher = (!store.isolated).then(|| config::ConfigWatcher::start(store.dir.clone(), bar));
        let mut clipboard = clipboard::ClipboardHistory::default();
        if !store.isolated {
            clipboard.load_from(&store.dir);
            clipboard.attach(bar, s.yes("ClipboardHistoryEnabled"));
        }
        let mut scene_hook = None;
        if !store.isolated {
            scenes::ForegroundHook::sync(&mut scene_hook, bar, &s);
        }
        let mut spotlight = spotlight::Spotlight::new(spot);
        if !store.isolated {
            spotlight.load_frecency(&store.dir);
            spotlight.set_wake(bar);
        }
        let mut quicklook = files::quicklook::QuickLook::new(ql);
        quicklook.set_wake(bar);
        let primary_screen = os::primary();
        let bar_dcomp = if use_dcomp_bar {
            render_gpu::with_engine(|eng| eng.create_dcomp_surface(bar, 1, 1).ok()).flatten()
        } else {
            None
        };
        let mut jobs = jobs::Jobs::default();
        jobs.portable = store.portable;
        Ok(Self {
            store,
            s,
            hinstance,
            icon,
            bar,
            panel,
            prefs,
            flyout: flyout::Layer::new(menu),
            multi: multibar::MultiBar::default(),
            registry,
            config_watcher,
            clipboard,
            spotlight,
            quicklook,
            shelf: None,
            clip_panel: None,
            scene_hook,
            scene_hidden: false,
            user_hidden: false,
            revealed_secondary: None,
            music_bar: bar::MusicBarState::default(),
            canvas: Canvas::new(1, 1, 1.)?,
            use_dcomp_bar,
            bar_dcomp,
            dcomp_retry: None,
            popup: None,
            view: None,
            prefs_motion: None,
            panel_morph: None,
            panel_closing: None,
            hover_since: None,
            panel_dirty: false,
            backdrop_since: None,
            ui: Default::default(),
            target: files::DropTarget::register(bar)?,
            panel_target: files::DropTarget::register(panel)?,
            folders: vec![],
            folders_loaded: false,
            empty_root_missing: false,
            root_watcher: None,
            preloader: files::Preloader::default(),
            listing: None,
            pills: vec![],
            overflow: vec![],
            hover: None,
            bar_pressed: None,
            panel_choice_down: None,
            opened: None,
            opened_screen: None,
            prev_foreground: HWND::default(),
            showing_quick: false,
            suppress_bar_up: false,
            quick: None,
            file: None,
            music: None,
            audio,
            metrics: metrics::Metrics::with_enabled(false, false, false, false, false),
            clock,
            glass: Default::default(),
            pg: Default::default(),
            jobs,
            launches: Default::default(),
            scene: String::new(),
            front: String::new(),
            screen: primary_screen,
            panel_screen: primary_screen,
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
            covered_since: None,
            bar_glass_slept: false,
            all_covered_since: None,
            deep_slept: false,
            session_locked: false,
            suspended: false,
            wts_registered: false,
            dragging_out: false,
            cpu_temp_alerted: false,
            last_bar_hash: 0,
            last_panel_sig: 0,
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
        let bar_raw = if self.store.isolated {
            0
        } else {
            self.bar.0 as isize
        };
        self.listing = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(files::folders(&s));
            if bar_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(bar_raw as *mut _)),
                        WM_WAKE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }
    fn poll_folders(&mut self, now: Instant) {
        if let Some(rx) = &self.listing {
            match rx.try_recv() {
                Ok(v) => {
                    self.listing = None;
                    let first_done = !self.folders_loaded;
                    self.folders_loaded = true;
                    if v != self.folders || (first_done && v.is_empty()) {
                        self.folders = v;
                        self.preload_icons();
                        self.dirty = true;
                        self.multi.mark_all_dirty();
                        self.draw_settings()
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.listing = None;
                }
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
        let root_changed = !self
            .s
            .str("StorageRoot")
            .eq_ignore_ascii_case(self.store.s.str("StorageRoot"));
        let folders_changed = root_changed
            || ["Folders", "LinkedFolders"]
                .iter()
                .any(|k| self.s[*k] != self.store.s[*k]);
        if folders_changed {
            self.listing = None;
            if root_changed {
                self.folders.clear();
                self.folders_loaded = false;
            }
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
        let resize = changed(&[
            "Scale",
            "ReserveDesktopSpace",
            "DesktopSpaceHeight",
            "BarDensity",
        ]);
        let hotkeys = changed(&[
            "RevealWithHotkey",
            "RevealHotkeyModifiers",
            "RevealHotkeyKey",
            "FolderShortcuts",
            "SpotlightEnabled",
            "ClipboardHistoryEnabled",
            "MicMuteHotkeyEnabled",
        ]);
        if !self.store.isolated {
            self.clipboard
                .attach(self.bar, self.s.yes("ClipboardHistoryEnabled"));
            scenes::ForegroundHook::sync(&mut self.scene_hook, self.bar, &self.store.s);
        }
        let show_folders_turned_on = self.s.yes("ShowFolders") && !old.yes("ShowFolders");
        let watcher_dead = !self
            .root_watcher
            .as_ref()
            .is_some_and(files::RootWatcher::is_alive);
        if initial
            || folders_changed
            || show_folders_turned_on
            || (self.s.yes("ShowFolders") && self.folders.is_empty())
        {
            self.list();
        }
        if !self.store.isolated && (initial || root_changed || watcher_dead) {
            self.root_watcher = files::RootWatcher::start(self.s.str("StorageRoot"), self.bar);
        }
        if old["AmbientVolume"] != self.s["AmbientVolume"] {
            self.clock.sync_settings(&self.s);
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
            self.multi.reset_all_glass();
            unsafe {
                let _ = SetWindowDisplayAffinity(self.bar, WDA_NONE);
            }
        }
        if old.str("UiFontFamily") != self.s.str("UiFontFamily")
            || old.dec("Scale") != self.s.dec("Scale")
        {
            self.music_bar.clear();
            self.multi.clear_music_caches();
        }
        if resize {
            self.resize()
        }
        self.registry.configure(&self.s);
        self.multi.sync(
            self.hinstance,
            w!("YukiDesk.Native.3"),
            os::primary(),
            &self.s,
            self.hidden,
            self.store.isolated,
        );
        self.multi.mark_all_dirty();
        if folders_changed || old["ShowFolders"] != self.s["ShowFolders"] {
            self.preload_icons();
        }
        self.render_bar();
        self.draw_settings();
        self.schedule()
    }
    fn configure(&mut self) {
        let s = &self.s;
        let all_covered = self.covered && self.multi.bars.iter().all(|b| b.covered);
        let deep_sleep = self.hidden
            || self.session_locked
            || self.suspended
            || (all_covered
                && self
                    .all_covered_since
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(45)));
        self.deep_slept = deep_sleep;
        let on = !deep_sleep && !all_covered;
        if deep_sleep {
            // 休眠仅释放后台采集线程与暂存缓存，保留 WDA_EXCLUDEFROMCAPTURE 与末帧底图，
            // 避免在 WS_EX_NOREDIRECTIONBITMAP 窗口上反复开关亲和力引发 DWM 黑闪或重绘风暴。
            self.glass.sleep();
            self.bar_glass_slept = true;
            self.multi.release_all_glass();
            render_gpu::trim_offscreen();
            if !self.panel_open() {
                self.popup = None;
                self.pg = Default::default();
                self.hover_since = None;
                self.panel_dirty = false;
            }
        }
        self.registry.set_paused(!on);
        // 短暂遮挡（<45s，例如 Alt+Tab 切屏）仅暂停采样并保留 60 秒监控历史与后台线程，
        // 避免频繁切屏冷启抖动；持续遮挡或锁屏/隐藏再彻底释放。
        let metrics_enabled = !deep_sleep;
        self.metrics.set_paused(!on);
        self.metrics.configure(
            metrics_enabled && s.yes("ShowMonitorCpu"),
            metrics_enabled && s.yes("ShowMonitorGpu"),
            metrics_enabled && s.yes("ShowMonitorMemory"),
            metrics_enabled && s.yes("ShowMonitorNetwork"),
            metrics_enabled && s.yes("ShowBattery"),
        );
        self.audio
            .set_spectrum_idle(s.yes("SpectrumIdleAnimation"));
        self.audio.configure(
            !deep_sleep && s.yes("ShowVolume"),
            (!deep_sleep || self.view.is_some()) && s.yes("ShowMusic"),
            on && s.yes("ShowSpectrum"),
            s.str("PreferredMediaSource"),
        );
    }
    /// 统一释放主屏与全部副屏的 DComp 表面后再重置共享 GPU 引擎，根除多屏乒乓互炸与跨设备 COM 混用。
    fn reset_all_dcomp(&mut self) {
        self.bar_dcomp = None;
        self.dcomp_retry = None;
        self.multi.clear_all_dcomp();
        render_gpu::reset_engine();
        self.dirty = true;
        self.sync_hit_cache();
    }

    /// 同步主副屏 DComp 顶栏的独立命中区域缓存，供 WM_NCHITTEST 零锁查表使用。
    fn sync_hit_cache(&self) {
        let base_opaque = self.s.dec("BarBgOpacity") > 0.01
            || (self.s.num("PillMaterial") >= 3 && self.s.dec("GlassGapFill") > 0.01)
            || self.s.num("BarStyle") == 3;
        let bar_h = bar::bar_height(&self.s);
        let mut zones = Vec::with_capacity(1 + self.multi.bars.len());
        if self.use_dcomp_bar {
            zones.push(BarHitZone {
                hwnd: self.bar.0 as isize,
                enabled: self.bar_dcomp.is_some(),
                opaque_all: base_opaque || self.target.active().is_some(),
                screen: self.screen,
                dpi: self.canvas.dpi,
                bar_h,
                pills: self.pills.iter().map(|p| (p.x, p.width)).collect(),
                islands: bar::island_rects(&self.pills, self.canvas.w, &self.s),
            });
        }
        for sb in &self.multi.bars {
            if sb.use_dcomp {
                zones.push(BarHitZone {
                    hwnd: sb.hwnd.0 as isize,
                    enabled: sb.dcomp.is_some(),
                    opaque_all: base_opaque
                        || sb.target.as_ref().is_some_and(|t| t.active().is_some()),
                    screen: sb.screen,
                    dpi: sb.canvas.dpi,
                    bar_h,
                    pills: sb.pills.iter().map(|p| (p.x, p.width)).collect(),
                    islands: bar::island_rects(&sb.pills, sb.canvas.w, &self.s),
                });
            }
        }
        let _ = HIT_CACHE.try_with(|cache| {
            if let Ok(mut slot) = cache.try_borrow_mut() {
                *slot = zones;
            }
        });
    }

    fn resize(&mut self) {
        unsafe {
            let r = self.screen;
            let w = (r.right - r.left).max(1);
            let dpi = os::dpi_for_rect(r) * self.s.dec("Scale");
            let h = (bar::bar_height(&self.s) * dpi).round().max(1.) as i32;
            let b = os::bounds(self.bar);
            if b.left != r.left
                || b.top != r.top
                || (self.use_dcomp_bar && ((b.right - b.left) != w || (b.bottom - b.top) != h))
            {
                let flags = if self.use_dcomp_bar {
                    SWP_NOZORDER | SWP_NOACTIVATE
                } else {
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                };
                let _ = SetWindowPos(self.bar, None, r.left, r.top, w, h, flags);
            }
            if self.canvas.dib.size != (SIZE { cx: w, cy: h }) || self.canvas.dpi != dpi {
                match Canvas::new(w, h, dpi) {
                    Ok(mut c) => {
                        apply_canvas_theme(&mut c, &self.s);
                        self.canvas = c;
                    }
                    Err(e) => log(e),
                }
            } else {
                apply_canvas_theme(&mut self.canvas, &self.s);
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
        platform::pin(self.bar, self.reveal.is_some() && self.revealed_secondary.is_none());
        if let Some(sh) = self.revealed_secondary {
            platform::pin(sh, self.reveal.is_some());
        }
    }
    fn show_bar(&mut self, show: bool) {
        unsafe {
            let visibility_changed = self.hidden == show;
            self.hidden = !show;
            self.covered = false;
            self.covered_since = None;
            self.bar_glass_slept = false;
            self.all_covered_since = None;
            self.deep_slept = false;
            self.close_panel();
            if !show {
                self.reveal = None;
                self.revealed_secondary = None;
                self.screen = os::primary();
            }
            self.configure();
            self.resize();
            if show {
                // 若隐藏期间显示器变更导致副屏列表被清空，恢复显示时必须先同步重建副屏顶栏。
                self.multi.sync(
                    self.hinstance,
                    w!("YukiDesk.Native.3"),
                    os::primary(),
                    &self.s,
                    false,
                    self.store.isolated,
                );
            }
            if visibility_changed {
                self.preload_icons();
            }
            if show {
                self.render_bar()
            }
            let _ = ShowWindow(self.bar, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            self.multi.set_visible(show, &self.s, self.store.isolated);
            self.pin();
            self.schedule();
        }
    }
    fn reveal(&mut self, shortcut: i32) {
        let target_screen = os::reveal_screen(&self.s);
        self.reveal = Some(Instant::now() + ms(self.s.num("RevealDurationSeconds") as u64 * 1000));
        self.panel_screen = target_screen;
        // 若目标副屏已有独立 SecondaryBar，原地置顶该副屏而非把主栏搬过去叠压产生双层重影与主屏工作区跳动。
        let existing_secondary = (self.s.num("BarDisplayMode") == 1 && target_screen != os::primary())
            .then(|| {
                self.multi
                    .bars
                    .iter()
                    .find(|b| b.screen == target_screen)
                    .map(|b| b.hwnd)
            })
            .flatten();
        if let Some(sec_hwnd) = existing_secondary {
            self.revealed_secondary = Some(sec_hwnd);
            if self.hidden {
                self.show_bar(true);
            } else {
                if let Some(sb) = self.multi.find_mut(sec_hwnd) {
                    sb.covered = false;
                    sb.covered_since = None;
                    sb.dirty = true;
                }
                platform::pin(sec_hwnd, true);
                self.render_bar();
                self.schedule();
            }
        } else {
            self.revealed_secondary = None;
            self.screen = target_screen;
            self.show_bar(true);
        }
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
        apply_canvas_theme(&mut self.canvas, &self.s);
        let a = self.audio.bar_snapshot();
        let m = self.metrics.snapshot();
        let widgets = self.registry.widgets();
        if !self.covered {
            let c = &self.canvas;
            let (pills, overflow) = bar::arrange(
                bar::build_with_widgets(
                    c,
                    &self.s,
                    &self.folders,
                    &a,
                    &m,
                    &self.clock,
                    &widgets,
                    self.folders_loaded,
                ),
                c.w,
            );
            // 顶栏状态指纹：内容、悬停、频谱、进度、封面和玻璃帧全未变化时跳过主屏重绘与整图上传。
            let mut h = DefaultHasher::new();
            for p in &pills {
                p.id.hash(&mut h);
                p.name.hash(&mut h);
                p.path.hash(&mut h);
                p.x.to_bits().hash(&mut h);
                p.width.to_bits().hash(&mut h);
            }
            let active = (self.panel_screen == self.screen)
                .then(|| {
                    self.opened.as_ref().and_then(|open| {
                        pills
                            .iter()
                            .position(|p| p.id == open.id && p.path == open.path)
                    })
                })
                .flatten();
            self.hover.hash(&mut h);
            active.hash(&mut h);
            self.bar_pressed.hash(&mut h);
            a.muted.hash(&mut h);
            a.has_session.hash(&mut h);
            a.playing.hash(&mut h);
            a.track.hash(&mut h);
            let prog_step = if a.duration > 0.5 && a.position >= 0. {
                ((a.position / a.duration).clamp(0., 1.) * 180.) as u32
            } else {
                0
            };
            prog_step.hash(&mut h);
            a.cover
                .as_ref()
                .map(|c| std::sync::Arc::as_ptr(c) as usize)
                .hash(&mut h);
            for b in a.bands {
                b.to_bits().hash(&mut h);
            }
            self.glass.revision().hash(&mut h);
            if let Some((r, txt)) = self.target.active() {
                (r.left, r.top, r.right, r.bottom, txt).hash(&mut h);
            }
            c.dark.hash(&mut h);
            c.accent.hash(&mut h);
            let fp = h.finish();
            if self.dirty || fp != self.last_bar_hash || self.music_bar.needs_frame() {
                self.last_bar_hash = fp;
                draw::perf::BAR_PAINTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let bar_h = bar::bar_height(&self.s);
                if self.dirty
                    || !pills
                        .iter()
                        .map(|p| (&p.path, p.x, p.width))
                        .eq(self.pills.iter().map(|p| (&p.path, p.x, p.width)))
                {
                    self.target.update(
                        pills
                            .iter()
                            .filter(|v| {
                                matches!(v.id, "folders" | "recycle") && !v.path.is_empty()
                            })
                            .map(|v| (v.zone_rect_in(c.dpi, bar_h), v.path.clone()))
                            .collect(),
                        self.s.yes("CopyOnFolderDrop"),
                    );
                }
                self.pills = pills;
                self.overflow = overflow;
                self.dirty = false;
                // 前置 DComp 重建到 paint 之前，防止恢复首帧底色在 D2D 与 Pass 0 中双重叠加闪烁。
                if self.use_dcomp_bar
                    && self.bar_dcomp.is_none()
                    && self.dcomp_retry.is_none_or(|t| Instant::now() >= t)
                {
                    self.bar_dcomp = render_gpu::with_engine(|eng| {
                        eng.create_dcomp_surface(
                            self.bar,
                            c.dib.size.cx as u32,
                            c.dib.size.cy as u32,
                        )
                        .ok()
                    })
                    .flatten();
                    if self.bar_dcomp.is_none() {
                        self.dcomp_retry = Some(Instant::now() + ms(500));
                    } else {
                        self.dcomp_retry = None;
                    }
                }
                let use_dcomp = self.bar_dcomp.is_some();
                let mut gpu_batch = Vec::new();
                c.start();
                bar::paint_with_music_batch(
                    c,
                    &self.s,
                    &self.glass,
                    &self.pills,
                    self.hover,
                    active,
                    self.bar_pressed,
                    &a,
                    &mut self.music_bar,
                    use_dcomp.then_some(&mut gpu_batch),
                );
                panels::feedback(c, &self.target);
                let mut need_dcomp_reset = false;
                if let Err(e) = c.end() {
                    log(e);
                } else if self.use_dcomp_bar {
                    if let Some(surface) = self.bar_dcomp.as_mut() {
                        let src = self.glass.gpu_frame_source(&self.s, c.dpi);
                        let (fk, sharp_opt) = match src {
                            Some((k, bytes, sw, sh, br)) => (k, Some((bytes, sw, sh, br))),
                            None => (0, None),
                        };
                        let bar_bg = bar::dcomp_bar_bg_premul(&self.s);
                        let res = render_gpu::with_engine(|eng| {
                            eng.present_dcomp_bar(
                                surface,
                                fk,
                                sharp_opt,
                                &gpu_batch,
                                bar_bg,
                                c.dib.bytes(),
                                c.dib.size.cx as u32,
                                c.dib.size.cy as u32,
                            )
                        });
                        if matches!(res, Some(Err(_)) | None) {
                            need_dcomp_reset = true;
                        }
                    }
                } else {
                    let point = POINT {
                        x: self.screen.left,
                        y: self.screen.top,
                    };
                    if let Err(e) = c.present(self.bar, point, 255) {
                        log(e)
                    }
                }
                if need_dcomp_reset {
                    self.reset_all_dcomp();
                    self.dcomp_retry = Some(Instant::now() + ms(500));
                }
            }
        }
        // 副屏独立按自身指纹渲染，绝不受主屏指纹早退或主屏被遮挡连坐阻断。
        if !self.multi.bars.is_empty() {
            let dark = os::dark(self.s.num("SettingsThemeMode"));
            let dynamic_accent = match self.s.num("AccentSource") {
                1 => os::system_accent_color(),
                2 => glass::wallpaper_dominant_color(),
                _ => None,
            };
            if self.multi.render_all(
                &self.s,
                &self.folders,
                self.folders_loaded,
                &a,
                &m,
                &self.clock,
                &widgets,
                dark,
                dynamic_accent,
                self.opened.as_ref(),
                self.panel_screen,
            ) {
                self.reset_all_dcomp();
                self.dcomp_retry = Some(Instant::now() + ms(500));
            }
        }
        self.sync_hit_cache();
    }
    fn schedule(&mut self) {
        if self.session_locked || self.suspended {
            if self.interval != 0 {
                unsafe {
                    let _ = KillTimer(Some(self.bar), TIME);
                }
                self.interval = 0;
            }
            return;
        }
        let now = Instant::now();
        let any_multi_visible = self.multi.bars.iter().any(|b| !b.covered);
        let shown = !self.hidden && (!self.covered || any_multi_visible);
        let need_edge_scan = self.s.yes("RevealOnTopEdge")
            && !self.hidden
            && self.reveal.is_none();
        let mut dt = if self.reveal.is_some()
            || self.listing.is_some()
            || self.preloader.pending()
            || (self.ui.search || self.ui.editor.is_some()) && self.view.is_some()
        {
            95
        } else if need_edge_scan {
            let p = os::cursor();
            let top = os::reveal_screen(&self.s).top;
            let dist = (p.y - top).abs();
            if dist <= 24 {
                60
            } else if dist <= 120 {
                120
            } else {
                300
            }
        } else {
            1000
        };
        if shown {
            if self.panel_open()
                || self.edge.is_some()
                || self.hover.is_some()
                || self.multi.any_hovered()
            {
                dt = dt.min(50);
            }
            if self.s.num("PillMaterial") >= 3 {
                if let Some(delay) = self.glass.next_delay(now) {
                    dt = dt.min(delay);
                }
                if let Some(delay) = self.multi.next_glass_delay(now) {
                    dt = dt.min(delay);
                }
            }
            if self.s.yes("ShowSpectrum")
                && let Some(interval) = self.audio.spectrum_interval()
            {
                dt = dt.min(interval);
            }
            if self.music_bar.needs_frame() || self.multi.any_music_frame() {
                dt = dt.min(24)
            }
        }
        if self.launches.pending() {
            dt = dt.min(95);
        }
        if let Some((start, _)) = self.hover_since {
            let rem = 48u32.saturating_sub(now.saturating_duration_since(start).as_millis() as u32);
            dt = dt.min(rem.max(10));
        }
        // Windows 的 SetTimer 在 15.6 ms 时钟上会把 16 ms 取整到两个时钟周期。
        if self.quicklook.is_animated() {
            dt = dt.min(100);
        }
        if self.view.is_some()
            && let Some(delay) = self.ui.toast_next_delay()
        {
            dt = dt.min(delay);
        }
        if self.animating
            || self.panel_morph.is_some()
            || self.panel_closing.is_some()
            || self.flyout.animating
            || self.file.as_ref().is_some_and(files::Panel::scrolling)
            || (self.opened.as_ref().is_some_and(|p| p.id == "clock") && self.clock.animating())
            || self.panel_dirty
            || self.prefs_motion.is_some()
            || self.view.is_some() && (self.ui.animating() || self.ui.toast_needs_redraw())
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
        if self.session_locked || self.suspended {
            self.schedule();
            return;
        }
        self.poll_launches();
        let now = Instant::now();
        let second = now.duration_since(self.last) >= ms(980);
        let p = os::cursor();
        if second {
            self.last = now;
            if self.clock.tick(&mut self.store.s) {
                self.s["FocusToday"] = self.store.s["FocusToday"].clone();
                self.save();
                os::toast_notify_async(
                    self.bar,
                    self.icon,
                    "YukiDesk 倒计时",
                    "倒计时已结束，打开时钟查看或重新开始。",
                );
            }
            if self.save_later
                && self.save_retry.is_none_or(|retry| now >= retry)
                && !self.ui.animating()
                && self.prefs_motion.is_none()
                && !self.animating
            {
                self.save()
            } else if !self.save_later
                && self
                    .config_watcher
                    .as_ref()
                    .is_some_and(config::ConfigWatcher::take_changed)
                && self.store.reload_if_external()
            {
                self.changed(false);
            }
            if !self.store.isolated {
                self.clipboard.flush_if_dirty(&self.store.dir);
                self.spotlight.flush_frecency_if_dirty(&self.store.dir);
            }
            if self.awake.is_some_and(|t| now >= t) {
                os::awake(false);
                self.awake = None;
            }
            if let Some(note) = {
                self.jobs.beta = self.s.yes("BetaChannel");
                self.jobs.poll(
                    !self.store.isolated && self.s.yes("AutoCheckUpdate"),
                    self.s.yes("AutoUpdate"),
                )
            } {
                os::tray(self.bar, self.icon, NIM_MODIFY, &note)
            }
            // CPU 高温预警（迟滞防抖：超过 CpuAlertTemp 触发原生 Toast，降温 5°C 重置）
            if !self.store.isolated
                && let Some(temp) = self.metrics.snapshot().cpu_temp
            {
                let limit = self.s.num("CpuAlertTemp").clamp(50, 105) as f64;
                if !self.cpu_temp_alerted && temp >= limit {
                    self.cpu_temp_alerted = true;
                    os::toast_notify_async(
                        self.bar,
                        self.icon,
                        "YukiDesk CPU 高温预警",
                        format!("当前处理器温度已达 {temp:.0} °C（阈值 {limit:.0} °C），请注意散热。"),
                    );
                } else if self.cpu_temp_alerted && temp <= limit - 5. {
                    self.cpu_temp_alerted = false;
                }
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
            let needs_poll_scenes = self.scene_hook.is_none()
                || self
                    .s
                    .items("AppScenes")
                    .iter()
                    .any(|r| r.yes("OnlyFullscreen") || r.yes("OnlyOnBattery"));
            if needs_poll_scenes
                && (!self.scene.is_empty()
                    || self.scene_hidden
                    || !self.s.items("AppScenes").is_empty()
                    || !self.s.items("EdgeExcludedApps").is_empty())
            {
                self.eval_scenes();
            }
            if now.duration_since(self.rare) >= ms(3000) {
                self.rare = now;
                if !self.store.isolated
                    && !self
                        .root_watcher
                        .as_ref()
                        .is_some_and(files::RootWatcher::is_alive)
                {
                    self.root_watcher =
                        files::RootWatcher::start(self.s.str("StorageRoot"), self.bar);
                    self.list();
                }
                if !self.hidden {
                    if !self.covered {
                        self.pin();
                    }
                    self.multi.pin_all();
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
        if self.panel_closing.is_some() {
            self.step_panel_closing(now);
        }
        self.quicklook.tick(&self.s);
        if self.panel_open() && (self.hidden || self.covered) {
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
                }
            } else {
                self.edge = None
            }
            if self.reveal.is_some_and(|t| now >= t)
                && !os::contains(
                    os::bounds(self.revealed_secondary.unwrap_or(self.bar)),
                    p,
                )
                && !self.panel_open()
            {
                let old_sec = self.revealed_secondary.take();
                self.reveal = None;
                if let Some(sh) = old_sec {
                    platform::pin(sh, false);
                } else {
                    self.screen = os::primary();
                    self.resize();
                    self.pin();
                }
                if self.scene_hidden || self.user_hidden {
                    self.show_bar(false);
                    return;
                }
                self.dirty = true
            }
            let mut cover_changed = false;
            if second {
                let hidden = self.s.yes("EcoWhenCovered")
                    && !self.panel_open()
                    && self.reveal.is_none()
                    && platform::covered(self.bar);
                if hidden != self.covered {
                    self.covered = hidden;
                    self.covered_since = hidden.then_some(now);
                    if !hidden {
                        self.bar_glass_slept = false;
                    }
                    cover_changed = true;
                    self.dirty = true;
                } else if hidden
                    && !self.bar_glass_slept
                    && self
                        .covered_since
                        .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(45))
                {
                    // 多屏下主屏单独遮挡满 45 秒也独立休眠主屏玻璃采样线程。
                    self.glass.sleep();
                    self.bar_glass_slept = true;
                }
            }
            if !self.session_locked && !self.suspended {
                if !self.covered || self.multi.bars.iter().any(|b| !b.covered) {
                    self.poll_panel(now);
                }
                let gl = !self.covered
                    && self.s.num("PillMaterial") >= 3
                    && self.glass.sample_with_batch(
                        self.bar,
                        POINT {
                            x: self.screen.left,
                            y: self.screen.top,
                        },
                        &self.canvas,
                        &self.s,
                        false,
                        self.bar_dcomp.is_some(),
                    );
                let (multi_gl, multi_cov_changed) =
                    self.multi.poll_glass_and_cover(&self.s, second, now);
                let all_covered = self.covered && self.multi.bars.iter().all(|b| b.covered);
                if all_covered {
                    self.all_covered_since.get_or_insert(now);
                } else {
                    self.all_covered_since = None;
                }
                if cover_changed
                    || multi_cov_changed
                    || (!self.deep_slept
                        && all_covered
                        && self
                            .all_covered_since
                            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(45)))
                {
                    self.configure();
                }
                let loud = self.s.yes("ShowSpectrum") && self.audio.spectrum_frame();
                let music_anim = self.music_bar.needs_frame() || self.multi.any_music_frame();
                if self.dirty || second || gl || multi_gl || loud || music_anim {
                    self.render_bar()
                }
            }
        }
        self.schedule()
    }
    fn event(&mut self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        unsafe {
            if msg == WM_PAINT {
                // 必须使用 BeginPaint/EndPaint 而非 ValidateRect：对 WS_EX_NOREDIRECTIONBITMAP 窗口，
                // ValidateRect 不会清除内核 WFINTERNALPAINT 标志，会导致 GetMessageW 无限合成 WM_PAINT
                // 吃满单核并彻底饿死低优先级的 WM_TIMER！
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                if hwnd == self.panel && self.panel_open() {
                    self.panel_dirty = true;
                    self.schedule()
                } else if hwnd == self.bar && self.use_dcomp_bar && self.bar_dcomp.is_none() {
                    self.dirty = true;
                    self.schedule();
                } else if let Some(sb) = self.multi.find_mut(hwnd)
                    && sb.use_dcomp
                    && sb.dcomp.is_none()
                {
                    sb.dirty = true;
                    self.schedule();
                }
                return true;
            }
            if msg == self.taskbar && hwnd == self.bar {
                os::tray(self.bar, self.icon, NIM_ADD, "");
                self.reserved = false;
                self.resize();
                self.multi.reset_reserved(&self.s, self.store.isolated);
                return true;
            }
            if hwnd == self.flyout.hwnd {
                if msg == WM_ENDSESSION {
                    if w.0 != 0 {
                        self.persist_and_release_system();
                    }
                    return true;
                }
                if msg == WM_CLOSE {
                    if self.flyout.canvas.is_some() {
                        self.panel_event(WM_CANCELMODE, w, l);
                    }
                    return true;
                }
                return self.flyout.canvas.is_some() && self.panel_event(msg, w, l);
            }
            if hwnd == self.spotlight.hwnd {
                if msg == WM_ENDSESSION {
                    if w.0 != 0 {
                        self.persist_and_release_system();
                    }
                    return true;
                }
                if msg == WM_CLOSE {
                    self.spotlight.close();
                    return true;
                }
                let (handled, act) = self.spotlight.event(msg, w, &self.s, &self.clipboard);
                if let Some(act) = act {
                    self.run_spotlight_action(act);
                }
                return handled;
            }
            if hwnd == self.quicklook.hwnd {
                if msg == WM_ENDSESSION {
                    if w.0 != 0 {
                        self.persist_and_release_system();
                    }
                    return true;
                }
                if msg == WM_CLOSE {
                    self.quicklook.close();
                    if self.panel_open() && IsWindowVisible(self.panel).as_bool() {
                        let _ = SetForegroundWindow(self.panel);
                        let _ = SetFocus(Some(self.panel));
                    }
                    return true;
                }
                let was_visible = self.quicklook.visible;
                let (handled, open_path) = self.quicklook.event(msg, w, &self.s);
                if let Some(open_path) = open_path {
                    let _ = self.open_target(open_path, true);
                } else if was_visible
                    && !self.quicklook.visible
                    && self.panel_open()
                    && IsWindowVisible(self.panel).as_bool()
                {
                    let _ = SetForegroundWindow(self.panel);
                    let _ = SetFocus(Some(self.panel));
                }
                return handled;
            }
            if msg == WM_ENDSESSION {
                if w.0 != 0 {
                    self.persist_and_release_system();
                }
                return true;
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
                } else if hwnd == self.bar {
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
            if self.multi.has(hwnd) {
                let p = os::cursor();
                match msg {
                    files::WM_DRAG => {
                        if let Some(sb) = self.multi.find_mut(hwnd) {
                            sb.dirty = true;
                        }
                        self.render_bar();
                    }
                    files::WM_CHANGED => {
                        if let Some(sb) = self.multi.find_mut(hwnd) {
                            if let Some((path, names)) =
                                sb.target.as_ref().and_then(|t| t.take_dropped())
                                && self.s.str("InboxFolder").eq_ignore_ascii_case(&path)
                            {
                                files::record_arrivals(&mut self.store.s, &path, &names);
                                self.save_later = true;
                            }
                            sb.dirty = true;
                        }
                        self.list();
                        self.render_bar();
                    }
                    WM_MOUSEMOVE => {
                        let mut changed_pill = None;
                        let mut changed = false;
                        if let Some(sb) = self.multi.find_mut(hwnd) {
                            let h = sb.hit(p);
                            if sb.hover != h {
                                changed = true;
                                sb.hover = h;
                                if sb.pressed.is_some() && sb.pressed != h {
                                    sb.pressed = None;
                                }
                                sb.dirty = true;
                                changed_pill = h.and_then(|idx| sb.pills.get(idx)).cloned();
                            }
                        }
                        if changed {
                            self.hover_since = None;
                            if let Some(pill) = changed_pill {
                                if !matches!(
                                    pill.id,
                                    "settings" | "power" | "thispc" | "recycle" | "spectrum" | "plugin"
                                ) {
                                    self.hover_since = Some((Instant::now(), hwnd));
                                } else if self.opened.as_ref().is_some_and(|q| pill.id != q.id) {
                                    self.close_panel();
                                }
                            }
                            self.render_bar();
                            self.schedule();
                        }
                    }
                    WM_LBUTTONDOWN => {
                        self.suppress_bar_up = false;
                        if let Some(sb) = self.multi.find_mut(hwnd) {
                            sb.pressed = sb.hit(p);
                            sb.dirty = true;
                            self.render_bar();
                        }
                    }
                    WM_LBUTTONUP => {
                        if std::mem::take(&mut self.suppress_bar_up) {
                            if let Some(sb) = self.multi.find_mut(hwnd) {
                                sb.pressed = None;
                                sb.dirty = true;
                            }
                            self.render_bar();
                            return true;
                        }
                        let clicked = self.multi.find_mut(hwnd).and_then(|sb| {
                            sb.pressed = None;
                            sb.dirty = true;
                            let idx = sb.hit(p)?;
                            Some((sb.screen, sb.pills[idx].clone()))
                        });
                        if let Some((scr, pill)) = clicked {
                            self.hover_since = None;
                            self.panel_screen = scr;
                            self.activate(pill);
                        }
                        self.render_bar();
                        self.schedule();
                    }
                    WM_LBUTTONDBLCLK => {
                        let dbl = self.multi.find_mut(hwnd).and_then(|sb| {
                            let idx = sb.hit(p)?;
                            let pill = sb.pills[idx].clone();
                            (matches!(pill.id, "folders" | "recycle") && !pill.path.is_empty())
                                .then_some(pill)
                        });
                        if let Some(pill) = dbl {
                            self.suppress_bar_up = true;
                            if self.open_target(pill.path, false) {
                                self.close_panel();
                            }
                        }
                    }
                    WM_RBUTTONUP => {
                        let right = self.multi.find_mut(hwnd).map(|sb| {
                            sb.pressed = None;
                            sb.dirty = true;
                            let hit = sb.hit(p).and_then(|idx| sb.pills.get(idx).cloned());
                            (sb.screen, hit)
                        });
                        if let Some((scr, hit)) = right {
                            self.panel_screen = scr;
                            if let Some(pill) = hit {
                                self.show_quick(
                                    quick::Sheet::for_pill(&pill, self.hidden),
                                    Some(pill),
                                );
                            } else {
                                self.tray_menu();
                            }
                        }
                    }
                    WM_MOUSEWHEEL => {
                        let on_vol = self.multi.find_mut(hwnd).is_some_and(|sb| {
                            sb.hit(p)
                                .and_then(|idx| sb.pills.get(idx))
                                .is_some_and(|pill| pill.id == "volume")
                        });
                        if on_vol {
                            self.audio.wheel_volume((w.0 >> 16) as i16);
                        }
                    }
                    WM_DPICHANGED => {
                        os::invalidate_monitors_cache();
                        let mons = os::monitors();
                        if let Some(sb) = self.multi.find_mut(hwnd) {
                            if let Some((_, rect)) = mons.into_iter().find(|(d, _)| d == &sb.device) {
                                sb.screen = rect;
                            }
                            sb.resize(&self.s, self.store.isolated);
                            sb.dirty = true;
                        }
                        self.render_bar();
                    }
                    os::SPACE if w.0 == ABN_POSCHANGED as usize => {
                        if let Some(sb) = self.multi.find_mut(hwnd) {
                            sb.resize(&self.s, self.store.isolated);
                            sb.dirty = true;
                        }
                        self.render_bar();
                    }
                    _ => return false,
                }
                return true;
            }
            match msg {
                WM_TIMER if w.0 == TIME => self.tick(),
                WM_WAKE => {
                    if w.0 == 1 {
                        scenes::ack_wake();
                        self.eval_scenes();
                    } else if w.0 == 2 {
                        self.audio.refresh_devices();
                        self.dirty = true;
                        self.tick();
                    } else {
                        if self.spotlight.visible && self.spotlight.take_index_dirty() {
                            self.spotlight.refresh_results(&self.s, &self.clipboard);
                            self.spotlight.draw(&self.s);
                        }
                        self.dirty = true;
                        self.tick();
                    }
                }
                0x031D /* WM_CLIPBOARDUPDATE */ => {
                    self.clipboard.on_update();
                    if self.clip_panel.is_some() {
                        self.panel_dirty = true;
                        self.schedule();
                    }
                }
                WM_HOTKEY if w.0 == 20 => {
                    if self.spotlight.visible {
                        self.spotlight.close();
                    } else {
                        self.prev_foreground = Self::external_foreground();
                        self.close_panel();
                        self.spotlight.open(&self.s, &self.folders, &self.clipboard);
                    }
                }
                WM_HOTKEY if w.0 == 21 => {
                    if self.opened.as_ref().is_some_and(|p| p.id == "clipboard") {
                        self.close_panel();
                    } else {
                        self.prev_foreground = Self::external_foreground();
                        self.panel_screen = os::reveal_screen(&self.s);
                        self.show_panel(Pill {
                            id: "clipboard",
                            name: "剪贴板历史".into(),
                            ..Default::default()
                        });
                    }
                }
                WM_HOTKEY if w.0 == 22 => {
                    use std::sync::atomic::{AtomicBool, Ordering};
                    static MIC_BUSY: AtomicBool = AtomicBool::new(false);
                    if MIC_BUSY
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                        .is_err()
                    {
                        return true;
                    }
                    let bar_raw = self.bar.0 as isize;
                    let icon_raw = self.icon.0 as isize;
                    let spawned = std::thread::Builder::new()
                        .name("YukiDesk GlobalMic".into())
                        .spawn(move || {
                            struct Guard;
                            impl Drop for Guard {
                                fn drop(&mut self) {
                                    MIC_BUSY.store(false, Ordering::Release);
                                }
                            }
                            let _g = Guard;
                            if let Some(next) = audio::devices::toggle_mic_muted() {
                                if bar_raw != 0 {
                                    let _ = PostMessageW(
                                        Some(HWND(bar_raw as *mut _)),
                                        WM_WAKE,
                                        WPARAM(2),
                                        LPARAM(0),
                                    );
                                }
                                os::toast_notify_async(
                                    HWND(bar_raw as *mut _),
                                    HICON(icon_raw as *mut _),
                                    "YukiDesk 麦克风控制",
                                    if next {
                                        "系统默认麦克风已静音（Ctrl+Shift+M 恢复）"
                                    } else {
                                        "系统默认麦克风已恢复收音"
                                    },
                                );
                            }
                        });
                    if spawned.is_err() {
                        MIC_BUSY.store(false, Ordering::Release);
                    }
                }
                WM_HOTKEY => self.reveal(w.0 as i32 - 10),
                TRIGGER => self.show_settings(false),
                os::TRAY => match l.0 as u32 {
                    WM_LBUTTONUP => self.show_settings(false),
                    WM_RBUTTONUP => self.tray_menu(),
                    _ => {}
                },
                WM_WTSSESSION_CHANGE => {
                    if w.0 == WTS_SESSION_LOCK as usize {
                        self.session_locked = true;
                        self.close_panel();
                        self.configure();
                        self.schedule();
                    } else if w.0 == WTS_SESSION_UNLOCK as usize {
                        self.session_locked = false;
                        self.covered = false;
                        self.covered_since = None;
                        self.bar_glass_slept = false;
                        self.all_covered_since = None;
                        self.deep_slept = false;
                        self.multi.on_resume();
                        self.configure();
                        self.dirty = true;
                        self.render_bar();
                        self.schedule();
                    }
                }
                WM_POWERBROADCAST => match w.0 as u32 {
                    PBT_APMSUSPEND => {
                        self.suspended = true;
                        self.close_panel();
                        self.configure();
                        self.schedule();
                    }
                    PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                        self.suspended = false;
                        self.covered = false;
                        self.covered_since = None;
                        self.bar_glass_slept = false;
                        self.all_covered_since = None;
                        self.deep_slept = false;
                        self.multi.on_resume();
                        self.configure();
                        self.metrics.refresh_now();
                        self.dirty = true;
                        self.render_bar();
                        self.schedule();
                    }
                    PBT_APMPOWERSTATUSCHANGE => {
                        self.metrics.refresh_now();
                        self.dirty = true;
                    }
                    _ => {}
                },
                WM_DPICHANGED => {
                    os::invalidate_monitors_cache();
                    if self.reveal.is_none() {
                        self.screen = os::primary();
                    }
                    self.resize();
                    self.multi.mark_all_dirty();
                    self.dirty = true;
                    self.render_bar();
                    self.schedule();
                }
                WM_DISPLAYCHANGE => {
                    os::invalidate_monitors_cache();
                    self.reveal = None;
                    self.close_panel_immediate();
                    self.screen = os::primary();
                    self.resize();
                    self.multi.sync(
                        self.hinstance,
                        w!("YukiDesk.Native.3"),
                        self.screen,
                        &self.s,
                        self.hidden,
                        self.store.isolated,
                    );
                    self.multi.mark_all_dirty();
                    self.dirty = true;
                    self.render_bar();
                    self.schedule();
                }
                WM_SETTINGCHANGE | 0x0320 /* WM_DWMCOLORIZATIONCOLORCHANGED */ => {
                    os::invalidate_theme_cache();
                    glass::notify_wallpaper_changed();
                    self.draw_settings();
                    self.multi.mark_all_dirty();
                    self.dirty = true;
                    self.render_bar();
                }
                os::SPACE if w.0 == ABN_POSCHANGED as usize => self.resize(),
                WM_MOUSEMOVE
                | WM_LBUTTONDOWN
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
    fn eval_scenes(&mut self) {
        let (proc_name, title, fullscreen) = os::foreground_info();
        self.front = proc_name.clone();
        if self.view.is_some() || self.panel_open() || self.store.isolated {
            return;
        }
        let on_battery = self
            .metrics
            .snapshot()
            .battery
            .map_or_else(os::on_battery_power, |b| !b.plugged);
        let matched = scenes::match_scene(&self.store.s, &proc_name, &title, fullscreen, on_battery);
        if matched.hide_bar != self.scene_hidden {
            self.scene_hidden = matched.hide_bar;
            let want_show = !self.user_hidden && !self.scene_hidden;
            if want_show == self.hidden {
                self.show_bar(want_show);
            }
        }
        if matched.preset != self.scene {
            self.scene = matched.preset;
            self.changed(false);
        }
    }
    /// 获取非本进程的外部前台窗口（用于剪贴板历史自动 `Ctrl+V` 精准归还焦点，避免陈旧窗口误粘贴）。
    pub(crate) fn external_foreground() -> HWND {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() {
                return HWND::default();
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid == std::process::id() {
                HWND::default()
            } else {
                fg
            }
        }
    }
    fn run_spotlight_action(&mut self, act: spotlight::SpotAction) {
        use spotlight::SpotAction::*;
        match act {
            OpenPath(p) => {
                let _ = self.open_target(p, true);
            }
            CopyText(t) => {
                os::copy_text(self.bar, &t);
            }
            CopyClip(id) => {
                self.clipboard.copy_back(id);
            }
            SettingsPage(page) => {
                self.show_settings(false);
                self.action(&format!("page:{page}"));
            }
            Power(idx) => os::power(self.bar, idx),
            Preset(idx) => {
                self.action(&format!("preset:{idx}"));
            }
            ToggleShelf => {
                self.panel_screen = os::reveal_screen(&self.s);
                self.show_panel(Pill {
                    id: "shelf",
                    name: "暂存架".into(),
                    ..Default::default()
                });
            }
            ToggleClipboard => {
                self.panel_screen = os::reveal_screen(&self.s);
                self.show_panel(Pill {
                    id: "clipboard",
                    name: "剪贴板历史".into(),
                    ..Default::default()
                });
            }
            FocusWindow(hwnd_raw) => unsafe {
                let target = HWND(hwnd_raw as *mut _);
                if IsWindow(Some(target)).as_bool() {
                    if IsIconic(target).as_bool() {
                        let _ = ShowWindow(target, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(target);
                }
            },
            OpenUrl(url) => {
                let _ = self.open_target(url, false);
            }
            ToggleFocus => {
                self.clock.toggle_focus(&self.s);
                self.dirty = true;
                self.render_bar();
            }
            ToggleTheme => {
                let cur = self.store.s.num("SettingsThemeMode");
                let dark = os::dark(cur);
                self.store.s["SettingsThemeMode"] = (if dark { 1 } else { 2 }).into();
                self.changed(true);
            }
            WebSearch(q) => {
                let encoded = spotlight::url_encode(&q);
                let _ = self.open_target(format!("https://www.bing.com/search?q={encoded}"), false);
            }
        }
    }
    fn tray_menu(&mut self) {
        self.show_quick(quick::Sheet::tray(self.hidden), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_hit_test_stays_accurate_without_borrowing_app() {
        let hwnd = HWND(0x1234usize as *mut _);
        let zones = vec![BarHitZone {
            hwnd: hwnd.0 as isize,
            enabled: true,
            opaque_all: false,
            screen: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            dpi: 1.5,
            bar_h: 46.0,
            pills: vec![(10.0, 60.0), (100.0, 80.0)],
            islands: vec![],
        }];
        let pack = |x: i32, y: i32| LPARAM(((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize);
        // 命中胶囊物理像素 (10*1.5..70*1.5 = 15..105, y = 20) -> 必须返回 HTCLIENT（避免 WindowFromPoint 重入误穿透闪烁）
        assert_eq!(bar_hit_test(&zones, hwnd, pack(40, 20)), Some(HTCLIENT as isize));
        // 命中两胶囊之间透明缝隙 (x = 120 -> 逻辑 80) -> 必须返回 HTTRANSPARENT（穿透防隐形点击墙）
        assert_eq!(
            bar_hit_test(&zones, hwnd, pack(120, 20)),
            Some(HTTRANSPARENT as isize)
        );
        // DComp 表面未就绪时必须整体穿透
        let mut disabled = zones.clone();
        disabled[0].enabled = false;
        assert_eq!(
            bar_hit_test(&disabled, hwnd, pack(40, 20)),
            Some(HTTRANSPARENT as isize)
        );
        // 非 DComp 窗口返回 None 交由 DefWindowProcW 处理
        assert_eq!(bar_hit_test(&zones, HWND(0x9999usize as *mut _), pack(40, 20)), None);
    }
}
