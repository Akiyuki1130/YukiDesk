//! --smoke 仅限独立测试配置，导出真实 DirectWrite 输出，不捕获用户桌面。
use super::*;
use std::{
    io::{self, Write},
    path::Path,
};
fn bmp(c: &Canvas, path: std::path::PathBuf) -> io::Result<()> {
    let bytes = c.dib.bytes();
    let size = bytes.len() as u32;
    if bytes.iter().all(|v| *v == 0) {
        return Err(io::Error::other("全透明画面"));
    }
    let mut f = fs::File::create(path)?;
    f.write_all(b"BM")?;
    for v in [
        size + 54,
        0,
        54,
        40,
        c.dib.size.cx as u32,
        (-c.dib.size.cy) as u32,
        0x00200001,
        0,
        size,
        0,
        0,
        0,
        0,
    ] {
        f.write_all(&v.to_le_bytes())?
    }
    f.write_all(bytes)
}

// 只合成两个离屏缓冲区。屏幕坐标可能为负，合成图按物理像素等比导出。
fn folder_menu(app: &mut App, x: f32, y: f32) -> Result<Canvas, Box<dyn std::error::Error>> {
    let file = app.file.as_mut().expect("文件夹面板未打开");
    assert!(!file.event(WM_RBUTTONUP, WPARAM(0), LPARAM(0), x, y, &mut app.store.s));
    app.draw_panel();
    app.step_file_menu(Instant::now() + ms(300));
    assert!(!app.flyout.animating);
    assert!(!unsafe { IsWindowVisible(app.flyout.hwnd).as_bool() });
    let panel = app.popup.as_ref().unwrap();
    let menu = app.flyout.canvas.as_ref().expect("未生成独立右键菜单");
    let p = app.point;
    let m = app.flyout.point;
    let left = p.x.min(m.x);
    let top = p.y.min(m.y);
    let right = (p.x + panel.dib.size.cx).max(m.x + menu.dib.size.cx);
    let bottom = (p.y + panel.dib.size.cy).max(m.y + menu.dib.size.cy);
    let result = Canvas::new(right - left, bottom - top, 1.)?;
    result.start();
    for (point, c) in [(p, panel), (m, menu)] {
        let size = c.dib.size;
        result.image(
            c.dib.bytes(),
            size.cx as u32,
            size.cy as u32,
            (point.x - left) as f32,
            (point.y - top) as f32,
            size.cx as f32,
            size.cy as f32,
        );
    }
    result.end()?;
    Ok(result)
}

fn scroll_folder(app: &mut App, out: &Path) -> io::Result<()> {
    let wheel = |app: &mut App, delta: i16| {
        let w = WPARAM((delta as u16 as usize) << 16);
        assert!(app.panel_event(WM_MOUSEWHEEL, w, LPARAM(0)));
    };
    let frame = |app: &mut App, time: Instant| {
        app.outside = None;
        app.poll_panel(time);
    };
    wheel(app, -120);
    if !app.file.as_ref().is_some_and(files::Panel::scrolling) {
        // 不足一屏、系统滚动行数为零或已停用动画。
        wheel(app, 120);
        return Ok(());
    }
    let start = Instant::now();
    let before = app.popup.as_ref().unwrap().dib.bytes().to_vec();
    frame(app, start + ms(43));
    let canvas = app.popup.as_ref().unwrap();
    assert!(canvas.dib.bytes() != before);
    bmp(canvas, out.join("panel-scroll.bmp"))?;
    frame(app, start + ms(250));
    assert!(!app.file.as_ref().unwrap().scrolling());
    wheel(app, 120);
    frame(app, Instant::now() + ms(250));
    assert!(!app.file.as_ref().unwrap().scrolling());
    Ok(())
}

fn small_folder(app: &mut App, out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let folder = out.join("项目资料");
    fs::create_dir_all(&folder)?;
    for name in ["任务列表.md", "会议记录.txt", "项目计划.csv"] {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join(name))?;
    }
    let duration = app.s["AnimationDurationMs"].clone();
    app.s["AnimationDurationMs"] = 120.into();
    app.show_panel(Pill {
        id: "folders",
        path: folder.to_string_lossy().into_owned(),
        ..Default::default()
    });
    assert!(!unsafe { IsWindowVisible(app.panel).as_bool() });
    let start = Instant::now();
    loop {
        app.outside = None;
        app.poll_panel(Instant::now());
        let file = app.file.as_ref().expect("小文件夹意外关闭");
        if file.revision() > 0 && !app.animating && start.elapsed() >= ms(250) {
            break;
        }
        assert!(start.elapsed() < ms(5000), "小文件夹加载超时");
        std::thread::sleep(ms(16));
    }
    let panel = app.popup.as_ref().unwrap();
    let size = panel.dib.size;
    assert_eq!(size.cx, (290. * panel.dpi).round() as i32);
    assert_eq!(size.cy, (246. * panel.dpi).round() as i32);
    bmp(panel, out.join("panel-small-folder.bmp"))?;
    // 三列网格最右侧图标的中心，菜单应能越过文件夹边界。
    let menu = folder_menu(app, 221., 133.)?;
    assert!(menu.dib.size.cx > size.cx || menu.dib.size.cy > size.cy);
    let left = (app.point.x - app.flyout.point.x).max(0);
    let top = (app.point.y - app.flyout.point.y).max(0);
    assert!(
        menu.dib
            .bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .any(|(i, pixel)| {
                let x = i as i32 % menu.dib.size.cx - left;
                let y = i as i32 / menu.dib.size.cx - top;
                pixel[3] > 128 && (!(0..size.cx).contains(&x) || !(0..size.cy).contains(&y))
            }),
        "菜单在文件夹以外的区域未绘制"
    );
    bmp(&menu, out.join("panel-small-menu.bmp"))?;
    assert!(app.panel_event(WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0)));
    assert!(app.flyout.animating);
    app.step_file_menu(Instant::now() + ms(300));
    assert!(!app.flyout.animating && app.flyout.canvas.is_none());
    assert!(app.opened.is_some() && app.file.is_some());
    assert_eq!(app.popup.as_ref().unwrap().dib.size, size);
    // 通过真实窗口的屏幕坐标命中面板之外的「置顶」。退出时重复抬键只生效一次。
    let path = folder.to_string_lossy();
    let before = app.store.s.clone();
    let _ = folder_menu(app, 221., 133.)?;
    let dpi = app.flyout.canvas.as_ref().unwrap().dpi;
    let point = POINT {
        x: app.flyout.point.x + (160. * dpi).round() as i32,
        y: app.flyout.point.y + (197. * dpi).round() as i32,
    };
    assert!(!os::contains(os::bounds(app.panel), point));
    for msg in [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONUP] {
        app.file_menu_event(msg, WPARAM(0), point);
    }
    assert!(app.flyout.animating);
    assert_eq!(before, app.store.s);
    app.step_file_menu(Instant::now() + ms(300));
    assert!(app.flyout.canvas.is_none());
    assert_eq!(
        app.store.s["FolderViews"][path.as_ref()]["Pinned"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    app.store.s = before;
    app.close_panel();
    app.s["AnimationDurationMs"] = duration;
    Ok(())
}

pub fn smoke(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let out = app.store.dir.join("render");
    fs::create_dir_all(&out)?;
    // 走启动时的异步目录发现与预取流程，模拟定时器轮询。
    let start = Instant::now();
    while start.elapsed() < ms(1250) || app.listing.is_some() || app.preloader.pending() {
        assert!(start.elapsed() < ms(8000), "小文件夹发现超时");
        app.poll_folders(Instant::now());
        std::thread::sleep(ms(16));
    }
    app.render_bar();
    bmp(&app.canvas, out.join("bar.bmp"))?;
    let mut sample = app.s.clone();
    for key in [
        "ShowDate",
        "ShowWeekday",
        "ShowMusic",
        "ShowSpectrum",
        "ShowVolume",
    ] {
        sample[key] = true.into();
    }
    sample["AnimationDurationMs"] = 0.into();
    let media = audio::Snapshot {
        has_session: true,
        title: "音乐播放中 · 这是一个用于检查长标题自动滚动的示例".into(),
        volume: Some(1.0),
        bands: std::array::from_fn(|i| ((i as f32) * 0.64).sin() * 0.4 + 0.5),
        ..Default::default()
    };
    let preview = Canvas::new(1920, 46, 1.)?;
    let items = bar::build(
        &preview,
        &sample,
        &[r"C:\示例\工作文件".into(), r"C:\示例\常用工具".into()],
        &media,
        &app.metrics.snapshot(),
        &app.clock,
    );
    let (pills, _) = bar::arrange(items, preview.w);
    preview.start();
    bar::paint(&preview, &sample, &Default::default(), &pills, None, &media);
    preview.end()?;
    bmp(&preview, out.join("bar-media.bmp"))?;
    let short = audio::Snapshot {
        title: "光".into(),
        ..media
    };
    let items = bar::build(
        &preview,
        &sample,
        &[],
        &short,
        &app.metrics.snapshot(),
        &app.clock,
    );
    let (pills, _) = bar::arrange(items, preview.w);
    preview.start();
    bar::paint(&preview, &sample, &Default::default(), &pills, None, &short);
    preview.end()?;
    bmp(&preview, out.join("bar-media-short.bmp"))?;
    // 校验 4 种顶栏形态（独立胶囊/分段多岛/悬浮长岛/贴边极简整条）与主题预设渲染
    for style in 0..4 {
        sample["BarStyle"] = style.into();
        sample["ThemePreset"] = (style % 6).into();
        preview.start();
        bar::paint(&preview, &sample, &Default::default(), &pills, Some(0), &short);
        preview.end()?;
        bmp(&preview, out.join(format!("bar-style-{style}.bmp")))?;
    }
    sample["BarStyle"] = 0.into();
    sample["ThemePreset"] = 0.into();
    for (theme, dpi, name) in [(1, 1., "light"), (2, 1.5, "dark")] {
        app.store.s["SettingsThemeMode"] = theme.into();
        app.view = Some(Canvas::new((900. * dpi) as _, (642. * dpi) as _, dpi)?);
        for i in 0..9 {
            app.ui.go(i);
            app.ui.anim = None;
            app.draw_settings();
            bmp(
                app.view.as_ref().unwrap(),
                out.join(format!("{name}-{i}.bmp")),
            )?;
        }
        for (page, action) in [
            (6, "clockPosition"),
            (2, "theme"),
            (2, "material"),
            (6, "pawn"),
            (6, "source"),
        ] {
            app.ui.go(page);
            app.action(action);
            app.ui.stop_motion();
            app.draw_settings();
            assert!(app.ui.picker.is_some());
            assert_eq!(app.ui.hit(238., 35.), "pickerBack");
            bmp(
                app.view.as_ref().unwrap(),
                out.join(format!("{name}-{action}.bmp")),
            )?;
            app.action("pickerBack");
            app.ui.stop_motion();
            assert!(app.ui.picker.is_none());
        }
        bmp(
            &crate::quick::preview_pc(dpi, theme == 2)?,
            out.join(format!("{name}-thispc.bmp")),
        )?;
        for i in 0..6 {
            app.ui.guide = Some(i);
            app.draw_settings();
            bmp(
                app.view.as_ref().unwrap(),
                out.join(format!("{name}-guide-{i}.bmp")),
            )?
        }
        app.ui.guide = None;
        app.ui.go(0);
        app.ui.anim = None;
        app.draw_settings();
        let initial = app.store.s.clone();
        app.ui.query = "SMTC".into();
        app.draw_settings();
        assert_eq!(app.ui.selected(), "source");
        app.ui.query.clear();
        app.draw_settings();
        app.action("preset:0");
        let minimal = app.store.s.clone();
        app.action("undo");
        assert_eq!(app.store.s, initial);
        app.action("redo");
        assert_eq!(app.store.s, minimal);
        app.action("undo");
        app.action("page:3");
        app.ui.anim = None;
        app.draw_settings();
        assert_eq!(app.ui.hit(830., 103.), "drop:1");
        app.action("drop:1");
        assert!(app.store.s.yes("CopyOnFolderDrop"));
        assert!(config::read(&app.store.dir.join("settings-v3.json"))?.yes("CopyOnFolderDrop"));
        app.action("drop:0");
        assert!(!app.store.s.yes("CopyOnFolderDrop"));
        app.action("folderView:1");
        assert!(app.store.s.yes("FolderCompact"));
        app.action("folderView:0");
        assert!(!app.store.s.yes("FolderCompact"));
        app.ui.query = "拖入操作".into();
        app.draw_settings();
        assert_eq!(app.ui.selected(), "drop");
        app.ui.query.clear();
    }
    app.view = None;
    app.ui.stop_motion();
    app.s["WallpaperOnlyCapture"] = true.into();
    check_windows(app);
    std::thread::sleep(ms(1350));
    app.render_bar();
    for p in app.pills.clone() {
        if p.id == "spectrum" {
            app.show_panel(p);
            assert!(app.opened.is_none());
            continue;
        }
        if !matches!(
            p.id,
            "folders" | "clock" | "volume" | "cpu" | "network" | "power"
        ) {
            continue;
        }
        let id = p.id;
        app.show_panel(p);
        let start = Instant::now();
        for _ in 0..25 {
            app.outside = None;
            app.poll_panel(Instant::now());
            let c = app.popup.as_ref().expect("未生成展开面板");
            let i =
                (c.dib.size.cx as usize * (c.dib.size.cy as usize / 2) + (8. * c.dpi) as usize) * 4;
            let bg = &c.dib.bytes()[i..i + 4];
            assert!(
                bg[3] > 170 && bg[3] < 255 && bg[..3].iter().any(|x| *x > 0),
                "{id}: {bg:?}"
            );
            if !app.animating && app.backdrop_since.is_some() {
                break;
            }
            std::thread::sleep(ms(16));
        }
        assert!(app.opened.is_some() && start.elapsed() < Duration::from_secs(10));
        app.draw_panel();
        if let Some(c) = &app.popup {
            bmp(c, out.join(format!("panel-{id}.bmp")))?
        }
        if id == "folders" {
            scroll_folder(app, &out)?;
            bmp(
                &folder_menu(app, 60., 130.)?,
                out.join("panel-folder-menu.bmp"),
            )?;
        }
        app.close_panel()
    }
    small_folder(app, &out)?;
    // 回归校验：空态「小文件夹」胶囊悬停/左键激活必须展开引导下拉面板，而非无反应或直接跳设置。
    let empty_folder_pill = Pill {
        id: "folders",
        name: "小文件夹".into(),
        width: 102.,
        path: String::new(),
        x: 180.,
        zone: 0,
        keep: false,
    };
    app.activate(empty_folder_pill);
    assert!(
        app.opened.as_ref().is_some_and(|p| p.id == "folders" && p.path.is_empty()),
        "空态小文件夹激活后应展开交互引导面板"
    );
    assert!(app.file.is_none(), "空态小文件夹不应创建空路径文件面板");
    app.draw_panel();
    if let Some(c) = &app.popup {
        bmp(c, out.join("panel-folders-empty.bmp"))?;
    }
    app.close_panel();
    fs::write(
        out.join("passed.txt"),
        concat!("YukiDesk ", env!("CARGO_PKG_VERSION")),
    )?;
    Ok(())
}

/// --bench 仅限独立测试配置，输出可量化的渲染、动画、空闲调度与内存/句柄基线指标。
pub fn bench(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    use crate::draw::perf;
    use std::sync::atomic::Ordering::Relaxed;
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };

    let out = app.store.dir.join("render");
    fs::create_dir_all(&out)?;

    // 1. 静态顶栏 120 帧渲染（包含媒体与监控）
    let mut sample = app.s.clone();
    sample["ShowDate"] = true.into();
    sample["ShowWeekday"] = true.into();
    sample["ShowMusic"] = true.into();
    sample["ShowSpectrum"] = true.into();
    sample["ShowVolume"] = true.into();
    let media = audio::Snapshot {
        has_session: true,
        title: "性能基准测试 · 长标题媒体跑马灯".into(),
        volume: Some(0.8),
        cover: Some(std::sync::Arc::new(audio::Cover::new(
            128,
            128,
            vec![200u8; 128 * 128 * 4],
        ))),
        bands: [0.4; 16],
        ..Default::default()
    };
    let preview = Canvas::new(1920, 46, 1.)?;
    perf::reset();
    let t0 = Instant::now();
    for _ in 0..120 {
        let items = bar::build(
            &preview,
            &sample,
            &[r"C:\示例\工作文件".into(), r"C:\示例\常用工具".into()],
            &media,
            &app.metrics.snapshot(),
            &app.clock,
        );
        let (pills, _) = bar::arrange(items, preview.w);
        preview.start();
        bar::paint(&preview, &sample, &Default::default(), &pills, None, &media);
        preview.end()?;
    }
    let bar_120_ms = t0.elapsed().as_secs_f64() * 1000.;
    let bar_bmp_creates = perf::BITMAP_CREATES.load(Relaxed);
    let bar_bmp_hits = perf::BITMAP_HITS.load(Relaxed);
    let bar_layout_creates = perf::LAYOUT_CREATES.load(Relaxed);

    // 2. 设置页山景悬停 60 帧重绘 + 窗口开关位移动画 30 帧
    app.store.s["SettingsThemeMode"] = 2.into();
    app.s["AnimationDurationMs"] = 180.into();
    app.show_settings(false);
    perf::reset();
    let t1 = Instant::now();
    for i in 0..60 {
        app.ui.hover = if i % 2 == 0 {
            "preset:0".into()
        } else {
            "preset:1".into()
        };
        app.draw_settings();
    }
    let settings_hover_60_ms = t1.elapsed().as_secs_f64() * 1000.;
    let settings_hover_ulw_full = perf::ULW_FULL.load(Relaxed);

    perf::reset();
    let t2 = Instant::now();
    app.hide_settings();
    while app.prefs_motion.is_some() {
        app.animate_settings();
        std::thread::sleep(ms(5));
    }
    let settings_motion_ms = t2.elapsed().as_secs_f64() * 1000.;
    let settings_motion_ulw_full = perf::ULW_FULL.load(Relaxed);
    let settings_motion_ulw_repos = perf::ULW_REPOS.load(Relaxed);

    // 3. 小文件夹 40 文件平滑滚动 60 帧
    let folder = out.join("bench-folder");
    fs::create_dir_all(&folder)?;
    for i in 0..40 {
        let name = format!("测试文档-{i:02}.txt");
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join(name));
    }
    app.s["AnimationDurationMs"] = 0.into();
    app.s["WallpaperOnlyCapture"] = true.into();
    app.show_panel(Pill {
        id: "folders",
        path: folder.to_string_lossy().into_owned(),
        ..Default::default()
    });
    let wait_start = Instant::now();
    loop {
        app.outside = None;
        app.poll_panel(Instant::now());
        if app.file.as_ref().is_some_and(|f| f.revision() > 0) {
            break;
        }
        if wait_start.elapsed() > ms(5000) {
            break;
        }
        std::thread::sleep(ms(10));
    }
    // 等待首屏图标就绪
    let icon_wait = Instant::now();
    while icon_wait.elapsed() < ms(400) {
        app.outside = None;
        app.poll_panel(Instant::now());
        std::thread::sleep(ms(16));
    }
    perf::reset();
    let t3 = Instant::now();
    for i in 0..60 {
        let delta: i16 = if i % 2 == 0 { -120 } else { 120 };
        let w = WPARAM((delta as u16 as usize) << 16);
        let _ = app.panel_event(WM_MOUSEWHEEL, w, LPARAM(0));
        app.draw_panel();
    }
    let folder_60_ms = t3.elapsed().as_secs_f64() * 1000.;
    let folder_bmp_creates = perf::BITMAP_CREATES.load(Relaxed);
    let folder_bmp_hits = perf::BITMAP_HITS.load(Relaxed);
    let folder_layout_creates = perf::LAYOUT_CREATES.load(Relaxed);
    app.close_panel();

    // 4. 空闲调度检测（无秒显 + 纯色 + 无声频谱，先排空启动期目录枚举以测真实稳态空闲）
    let drain = Instant::now();
    while (app.listing.is_some() || app.preloader.pending()) && drain.elapsed() < ms(3000) {
        app.poll_folders(Instant::now());
        std::thread::sleep(ms(16));
    }
    let empty_audio = audio::Snapshot::default();
    preview.start();
    bar::paint(&preview, &sample, &Default::default(), &[], None, &empty_audio);
    preview.end()?;
    app.s["ShowSeconds"] = false.into();
    app.s["ShowMonitorCpu"] = false.into();
    app.s["ShowMonitorGpu"] = false.into();
    app.s["ShowMonitorMemory"] = false.into();
    app.s["ShowMonitorNetwork"] = false.into();
    app.s["ShowBattery"] = false.into();
    app.s["ShowMusic"] = false.into();
    app.s["ShowSpectrum"] = false.into();
    app.s["SpectrumIdleAnimation"] = false.into();
    app.s["PillMaterial"] = 0.into();
    app.s["RevealOnTopEdge"] = false.into();
    app.s["EcoWhenCovered"] = false.into();
    app.covered = false;
    app.covered_since = None;
    app.configure();
    app.render_bar();
    app.schedule();
    let idle_timer_ms = app.interval;
    perf::reset();
    for _ in 0..3 {
        app.last = Instant::now() - ms(1000);
        app.tick();
    }
    let idle_3s_bar_paints = perf::BAR_PAINTS.load(Relaxed);

    // 5. 内存与句柄统计
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    let ws_kb = unsafe {
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut mem,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .is_ok()
        {
            mem.WorkingSetSize / 1024
        } else {
            0
        }
    };
    let gdi_objs = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    let user_objs = unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) };

    // 5. M4 GPU HLSL 液态玻璃 60 帧硬件渲染基线
    let gpu_backend = crate::render_gpu::backend_status();
    let gpu_glass_60_ms = crate::render_gpu::with_engine(|eng| {
        let sharp = vec![128u8; 320 * 46 * 4];
        let mut out_buf = Vec::new();
        let uniforms = crate::render_gpu::GlassUniforms {
            rect_size_radius_edge: [160., 38., 19., 10.0],
            uv_origin_extent: [0., 0., 0.5, 1.],
            tint_rgb_amount: [0.95, 0.92, 0.9, 0.14],
            optics: [0.9, 0.55, 0.55, 0.3],
            extra: [0.2, 0.5, 320., 46.],
        };
        let t_gpu = Instant::now();
        for _ in 0..60 {
            let _ = eng.render_liquid_glass(&sharp, 320, 46, 18., 160, 38, uniforms, &mut out_buf);
        }
        t_gpu.elapsed().as_secs_f64() * 1000.
    })
    .unwrap_or(-1.);

    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "portable_mode": app.store.portable,
        "gpu_backend": gpu_backend,
        "gpu_hlsl_glass_60_ms": (gpu_glass_60_ms * 100.).round() / 100.,
        "bar_120_ms": (bar_120_ms * 100.).round() / 100.,
        "bar_bmp_creates": bar_bmp_creates,
        "bar_bmp_hits": bar_bmp_hits,
        "bar_layout_creates": bar_layout_creates,
        "settings_hover_60_ms": (settings_hover_60_ms * 100.).round() / 100.,
        "settings_hover_ulw_full": settings_hover_ulw_full,
        "settings_motion_ms": (settings_motion_ms * 100.).round() / 100.,
        "settings_motion_ulw_full": settings_motion_ulw_full,
        "settings_motion_ulw_repos": settings_motion_ulw_repos,
        "folder_60_ms": (folder_60_ms * 100.).round() / 100.,
        "folder_bmp_creates": folder_bmp_creates,
        "folder_bmp_hits": folder_bmp_hits,
        "folder_layout_creates": folder_layout_creates,
        "idle_timer_ms": idle_timer_ms,
        "idle_3s_bar_paints": idle_3s_bar_paints,
        "working_set_kb": ws_kb,
        "gdi_objects": gdi_objs,
        "user_objects": user_objs,
    });
    fs::write(out.join("bench.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(())
}

// 在隐藏的分层窗口上走真实事件路径，不抢占桌面焦点或操作系统设置。
fn check_windows(app: &mut App) {
    let duration = app.s["AnimationDurationMs"].clone();
    app.s["AnimationDurationMs"] = 120.into();
    let settle = |app: &mut App| {
        let start = Instant::now();
        while app.prefs_motion.is_some() {
            assert!(start.elapsed() < ms(1500));
            std::thread::sleep(ms(10));
            app.animate_settings();
        }
    };
    app.show_settings(false);
    assert!(app.prefs_motion.is_some());
    settle(app);
    let bounds = os::bounds(app.prefs);
    app.action("page:6");
    app.action("clockPosition");
    assert!(app.ui.picker.is_some());
    app.setting_event(WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
    assert!(app.ui.picker.is_none() && app.ui.page == 6);
    app.action("close");
    assert!(app.view.is_some() && app.prefs_motion.is_some());
    std::thread::sleep(ms(25));
    app.animate_settings();
    app.show_settings(false);
    settle(app);
    assert_eq!(os::bounds(app.prefs), bounds);
    app.event(app.prefs, WM_CLOSE, WPARAM(0), LPARAM(0));
    settle(app);
    assert!(app.view.is_none());
    app.s["AnimationDurationMs"] = 0.into();
    app.audio.configure(false, false, false, "");
    app.activate(Pill {
        id: "music",
        ..Default::default()
    });
    assert!(app.opened.as_ref().is_some_and(|pill| pill.id == "music"));
    app.close_panel();
    app.configure();
    let wizard_marker = app.store.dir.join("setup-wizard-seen");
    if !wizard_marker.exists() {
        app.show_settings(true);
        assert!(app.ui.guide.is_some() && !wizard_marker.exists());
        app.event(app.prefs, WM_CLOSE, WPARAM(0), LPARAM(0));
        assert!(app.view.is_none() && !wizard_marker.exists());
        app.show_settings(true);
        app.action("skip");
        assert!(app.view.is_none() && wizard_marker.exists());
        fs::remove_file(&wizard_marker).unwrap();
        app.show_settings(true);
        for _ in 0..6 {
            app.action("next");
        }
        assert!(app.view.is_none() && wizard_marker.exists());
        fs::remove_file(&wizard_marker).unwrap();
    }
    app.show_settings(false);
    assert!(app.prefs_motion.is_none() && app.view.is_some());
    app.setting_event(WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
    assert!(app.view.is_none());
    let pc = Pill {
        id: "thispc",
        x: 90.,
        width: 38.,
        ..Default::default()
    };
    app.show_quick(quick::Sheet::for_pill(&pc, false), Some(pc.clone()));
    assert!(app.quick.is_some() && app.popup.is_some());
    app.panel_event(WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
    assert!(!app.panel_open());
    app.s["AnimationDurationMs"] = 120.into();
    app.show_quick(quick::Sheet::for_pill(&pc, false), Some(pc));
    assert!(app.quick.is_some() && app.animating);
    std::thread::sleep(ms(140));
    app.poll_panel(Instant::now());
    assert!(app.panel_event(WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0)));
    assert!(app.quick.is_some() && app.animating);
    let start = Instant::now();
    while app.panel_open() {
        assert!(start.elapsed() < ms(1500), "快捷菜单退场超时");
        std::thread::sleep(ms(10));
        app.poll_panel(Instant::now());
    }
    assert!(!app.animating);
    app.s["AnimationDurationMs"] = duration;
}
