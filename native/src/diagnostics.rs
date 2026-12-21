//! --smoke 仅限独立测试配置，导出真实 DirectWrite 输出，不捕获用户桌面。
use super::*;
use std::io::{self, Write};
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
pub fn smoke(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let out = app.store.dir.join("render");
    fs::create_dir_all(&out)?;
    app.folders = files::folders(&app.s);
    std::thread::sleep(ms(1250));
    app.render_bar();
    bmp(&app.canvas, out.join("bar.bmp"))?;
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
        app.ui.query = "拖入操作".into();
        app.draw_settings();
        assert_eq!(app.ui.selected(), "drop");
        app.ui.query.clear();
    }
    app.view = None;
    std::thread::sleep(ms(1350));
    app.render_bar();
    for p in app.pills.clone() {
        if !matches!(
            p.id,
            "folders" | "clock" | "volume" | "cpu" | "spectrum" | "network" | "power"
        ) {
            continue;
        }
        let id = p.id;
        app.show_panel(p);
        if id == "folders" {
            std::thread::sleep(ms(150));
            app.panel_event(WM_TIMER, WPARAM(0), LPARAM(0));
        }
        app.draw_panel();
        if let Some(c) = &app.popup {
            bmp(c, out.join(format!("panel-{id}.bmp")))?
        }
        app.close_panel()
    }
    fs::write(out.join("passed.txt"), "YukiDesk 3.0.0")?;
    Ok(())
}
