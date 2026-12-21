use super::*;
use settings::{MODS, PRESETS};
use windows::Win32::System::{
    DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
    Memory::{GlobalLock, GlobalSize, GlobalUnlock},
};
pub(crate) fn paste(hwnd: HWND) -> String {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return String::new();
        }
        let mut s = String::new();
        if let Ok(h) = GetClipboardData(13) {
            let handle = HGLOBAL(h.0);
            let ptr = GlobalLock(handle).cast::<u16>();
            if !ptr.is_null() {
                let slice = std::slice::from_raw_parts(ptr, (GlobalSize(handle) / 2).min(4096));
                s = String::from_utf16_lossy(slice.split(|v| *v == 0).next().unwrap_or(&[]))
                    .replace(['\n', '\r'], " ");
                let _ = GlobalUnlock(handle);
            }
        }
        let _ = CloseClipboard();
        s
    }
}
fn group(s: &Value) -> Value {
    Value::Array(MODS.iter().map(|k| s[*k].clone()).collect())
}
fn restore(s: &mut Value, v: &Value) {
    for (i, k) in MODS.iter().enumerate() {
        s[*k] = v[i].clone()
    }
}
fn choice(hwnd: HWND, items: &[(String, String)]) -> Option<String> {
    let names = items.iter().map(|v| v.1.as_str()).collect::<Vec<_>>();
    let i = os::menu(hwnd, &names);
    items.get(i.checked_sub(1)?).map(|v| v.0.clone())
}
fn limits(k: &str) -> (f64, f64, bool) {
    match k {
        "FocusMinutes" => (1., 120., true),
        "BreakMinutes" => (1., 60., true),
        "DesktopSpaceHeight" => (32., 200., true),
        "RevealEdgeDwellMs" => (0., 1500., true),
        "RevealDurationSeconds" => (1., 30., true),
        "HoverCloseDelayMs" => (80., 2000., true),
        "AnimationDurationMs" | "WallpaperFadeDurationMs" => (0., 1200., true),
        "GlassMaxFps" => (0., 300., true),
        "GlassBlurRadius" => (0., 60., false),
        "BorderThickness" => (0., 4., false),
        "Scale" => (0.75, 1.5, false),
        "GlassOpacity" | "ThemeOpacity" => (0.05, 1., false),
        _ => (0., 1., false),
    }
}
impl App {
    pub fn show_settings(&mut self, guide: bool) {
        unsafe {
            self.close_panel();
            if !self.scene.is_empty() {
                self.scene.clear();
                self.changed(false)
            }
            let page = if !guide && self.ui.guide.is_some() {
                0
            } else {
                self.ui.page
            };
            self.ui.guide = guide.then_some(0);
            self.ui.go(if guide { 1 } else { page });
            let r = os::primary();
            let dpi = (GetDpiForWindow(self.prefs) as f32 / 96.)
                .min((r.right - 16) as f32 / 900.)
                .min((r.bottom - 55) as f32 / 642.);
            let w = (900. * dpi) as i32;
            let h = (642. * dpi) as i32;
            if self.view.is_none() {
                let _ = SetWindowPos(
                    self.prefs,
                    Some(HWND_TOP),
                    (r.right - w) / 2,
                    (r.bottom - h - 30) / 2,
                    w,
                    h,
                    SWP_NOACTIVATE,
                );
            }
            self.view = Canvas::new(w, h, dpi).map_err(log).ok();
            self.previous = None;
            if self.view.is_none() {
                os::notice(
                    self.bar,
                    "设置界面未能初始化。请查看数据目录下的 native.log。",
                );
                return;
            }
            self.configure();
            self.draw_settings();
            self.schedule();
            let _ = ShowWindow(self.prefs, SW_SHOW);
            let _ = SetForegroundWindow(self.prefs);
            let _ = SetFocus(Some(self.prefs));
            if guide && let Err(e) = fs::write(self.store.dir.join("setup-wizard-seen"), b"3.0.0") {
                log(e)
            }
        }
    }
    pub fn hide_settings(&mut self) {
        unsafe {
            let _ = ShowWindow(self.prefs, SW_HIDE);
        }
        self.view = None;
        self.previous = None;
        self.configure();
        self.ui.anim = None;
        self.ui.editor = None;
        if self.ui.guide.is_some() {
            self.ui.page = 0;
        }
        self.ui.guide = None;
        self.ui.undo.clear();
        self.ui.redo.clear();
        self.ui.keys = false;
    }
    pub fn draw_settings(&mut self) {
        if let Some(c) = &mut self.view {
            self.ui.status.clone_from(&self.jobs.status);
            self.ui.note.clone_from(&self.jobs.note);
            c.theme(os::dark(self.store.s.num("SettingsThemeMode")));
            c.start();
            self.ui.draw(c, &self.store.s, &self.folders);
            if let (Some(old), Some(start)) = (&self.previous, self.ui.anim) {
                let t = (start.elapsed().as_secs_f32() * 1000.
                    / self.s.num("AnimationDurationMs").max(1) as f32)
                    .min(1.);
                c.clip(198., 58., c.w - 198., c.h - 65.);
                c.composite(
                    old,
                    c.dib.size.cx as u32,
                    c.dib.size.cy as u32,
                    -12. * t,
                    0.,
                    c.w,
                    c.h,
                    (1. - t).powi(2),
                );
                c.unclip();
            } else {
                self.previous = None;
            }
            let r = os::bounds(self.prefs);
            if let Err(e) = c.end().and_then(|_| {
                c.present(
                    self.prefs,
                    POINT {
                        x: r.left,
                        y: r.top,
                    },
                    255,
                )
            }) {
                log(e)
            }
        }
    }
    fn manage(&mut self, id: &str, v: Option<&str>) {
        if let Some((title, value)) =
            manage::run(self.prefs, id, &mut self.store.s, &self.folders, v)
        {
            self.ui.edit(id, &title, &value)
        }
    }
    fn accept(&mut self) {
        let Some(e) = self.ui.editor.take() else {
            return;
        };
        let id = &e.id;
        let val = e.value.trim();
        if let Some(k) = id.strip_prefix('#') {
            let (min, max, int) = limits(k);
            let Ok(n) = val.replace(',', ".").parse::<f64>() else {
                self.ui.editor = Some(e);
                return;
            };
            if !(min..=max).contains(&n) || (int && n.fract() != 0.) {
                os::notice(
                    self.prefs,
                    &format!(
                        "请输入 {min} 到 {max} 之间的{}。",
                        if int { "整数" } else { "数值" }
                    ),
                );
                self.ui.editor = Some(e);
                return;
            }
            self.store.s[k] = if int {
                Value::from(n as i64)
            } else {
                Value::from(n)
            }
        } else if let Some(k) = id.strip_prefix('$') {
            let t = val.trim_start_matches('#');
            if t.len() != 6 || !t.bytes().all(|c| c.is_ascii_hexdigit()) {
                os::notice(self.prefs, "请输入六位颜色值，例如 #F5A57B。");
                self.ui.editor = Some(e);
                return;
            }
            self.store.s[k] = format!("#{}", t.to_uppercase()).into()
        } else if id == "exclude" {
            self.store.s["EdgeExcludedApps"] = Value::Array(
                val.split([',', '，', ';', '；'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(Value::from)
                    .collect(),
            )
        } else if id.starts_with("manage:") {
            self.manage(id, Some(val))
        }
    }
    pub fn action(&mut self, id: &str) {
        if matches!(id, "back" | "next")
            || id.starts_with("page:")
            || id.starts_with("preview:")
            || id.starts_with("step:")
        {
            // 只在切页时保留一帧，动画结束即释放。
            self.previous = self.view.as_ref().map(|c| c.dib.bytes().to_vec());
        }
        let h = self.prefs;
        let before = self.store.s.clone();
        if id.is_empty() {
            return;
        }
        let s = &mut self.store.s;
        if let Some(k) = id.strip_prefix('?') {
            let on = !s.yes(k);
            if k == "AutoStart" && !self.store.isolated && !os::autostart(on) {
                os::notice(h, "未能修改登录启动项。");
                return;
            }
            s[k] = Value::Bool(on);
        } else if let Some(k) = id.strip_prefix('#') {
            let (min, max, _) = limits(k);
            self.ui.edit(
                id,
                &format!("输入数值    {min} – {max}"),
                &s.dec(k).to_string(),
            )
        } else if let Some(k) = id.strip_prefix('$') {
            self.ui.edit(id, "颜色    #RRGGBB", s.str(k))
        } else if let Some(t) = id.strip_prefix("preview:") {
            if let Some((page, _)) = t.split_once(':') {
                self.ui.go(page.parse().unwrap_or(0));
            }
        } else if let Some(t) = id.strip_prefix("page:") {
            self.ui.go(t.parse().unwrap_or(0));
        } else if let Some(t) = id.strip_prefix("preset:") {
            if let Some(v) = PRESETS.get(t.parse::<usize>().unwrap_or(0)) {
                for (k, b) in MODS.iter().zip(v.2.bytes()) {
                    s[*k] = (b == b'1').into()
                }
            }
        } else if let Some(t) = id.strip_prefix("step:") {
            self.ui.guide = t.parse().ok();
            self.ui.go(1);
        } else if id.starts_with("manage:") {
            self.manage(id, None)
        } else if let Some(t) = id.strip_prefix("layout:") {
            let key = t.split(':').next().unwrap_or("");
            if let Some(rows) = s["BarLayout"].as_array_mut()
                && let Some(i) = rows.iter().position(|v| v.str("Id") == key)
            {
                let n = os::menu(
                    h,
                    &[
                        "放在左侧",
                        "放在中间",
                        "放在右侧",
                        "",
                        "向前移动",
                        "向后移动",
                        if rows[i].yes("KeepVisible") {
                            "取消优先显示"
                        } else {
                            "优先显示"
                        },
                    ],
                );
                match n {
                    1..=3 => {
                        rows[i]["Zone"] = (n - 1).into();
                        if key == "clock" {
                            s["TimeOnRight"] = (n == 3).into()
                        }
                    }
                    5 if i > 0 => rows.swap(i, i - 1),
                    6 if i + 1 < rows.len() => rows.swap(i, i + 1),
                    7 => rows[i]["KeepVisible"] = (!rows[i].yes("KeepVisible")).into(),
                    _ => {}
                }
            }
        } else {
            match id {
                "search" => self.ui.search = true,
                "cancel" => {
                    self.ui.editor = None;
                    self.ui.keys = false
                }
                "accept" => self.accept(),
                "guide" => {
                    self.show_settings(true);
                    return;
                }
                "next" | "back" => {
                    let i = self.ui.guide.unwrap_or(0);
                    if id == "next" && i >= 5 {
                        self.hide_settings();
                        return;
                    }
                    self.ui.guide = Some(if id == "next" {
                        i + 1
                    } else {
                        i.saturating_sub(1)
                    });
                    self.ui.go(1)
                }
                "skip" | "close" => {
                    self.hide_settings();
                    return;
                }
                "hotkey" => self.ui.keys = true,
                "drop:0" => s["CopyOnFolderDrop"] = false.into(),
                "drop:1" => s["CopyOnFolderDrop"] = true.into(),
                "drop" => s["CopyOnFolderDrop"] = (!s.yes("CopyOnFolderDrop")).into(),
                "undo" => {
                    if let Some(v) = self.ui.undo.pop() {
                        self.ui.redo.push(group(s));
                        restore(s, &v)
                    }
                }
                "redo" => {
                    if let Some(v) = self.ui.redo.pop() {
                        self.ui.undo.push(group(s));
                        restore(s, &v)
                    }
                }
                "theme" => {
                    let n = os::menu(h, &["跟随系统", "浅色", "深色"]);
                    if n > 0 {
                        s["SettingsThemeMode"] = (n - 1).into()
                    }
                }
                "material" => {
                    let n = os::menu(h, &["纯色", "高斯模糊", "液态玻璃"]);
                    if n > 0 {
                        s["PillMaterial"] = [0, 3, 4][n - 1].into()
                    }
                }
                "style" => {
                    let n = os::menu(h, &["清透", "柔雾", "自定义"]);
                    if n > 0 {
                        s["PillMaterial"] = 4.into();
                        s["GlassStyle"] = (n - 1).into();
                        if n < 3 {
                            s["GlassFrost"] = if n == 1 { 0.25 } else { 0.75 }.into()
                        }
                    }
                }
                "exclude" => {
                    let val = s
                        .items("EdgeExcludedApps")
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.ui
                        .edit(id, "排除应用    用逗号分隔程序名，例如 game.exe", &val)
                }
                "screen" | "zone" | "gpu" | "source" => {
                    let (key, default, options) = match id {
                        "screen" => (
                            "RevealDisplayName",
                            "主显示器",
                            os::monitors()
                                .into_iter()
                                .map(|(n, r)| {
                                    (
                                        n.clone(),
                                        format!(
                                            "{}   {} × {}",
                                            n,
                                            r.right - r.left,
                                            r.bottom - r.top
                                        ),
                                    )
                                })
                                .collect(),
                        ),
                        "zone" => ("SecondTimeZoneId", "关闭", clock::zones()),
                        "gpu" => ("MonitorGpuLuid", "自动选择", metrics::gpu_choices()),
                        _ => (
                            "PreferredMediaSource",
                            "跟随系统",
                            self.audio.snapshot().sources,
                        ),
                    };
                    let mut items = vec![(String::new(), default.to_owned())];
                    items.extend(options);
                    if let Some(value) = choice(h, &items) {
                        s[key] = value.into()
                    }
                }
                "pawn" => self.jobs.pawn(h),
                "update" => {
                    if self.jobs.update(h) {
                        unsafe { PostQuitMessage(0) }
                    }
                }
                "data" => os::open(&self.store.dir.to_string_lossy()),
                "repo" => os::open("https://github.com/Akiyuki1130/YukiDesk"),
                "site" => os::open("https://akiyuki.cn/post/yukidesk-desktop-bar"),
                "license" => os::notice(
                    h,
                    "YukiDesk · Rust 原生版\n\n拼音数据来自 Unicode Unihan 17.0.0。\nAMDFamily17 来自 PawnIO.Modules，适用 LGPL-2.1。\n使用 windows-rs、serde_json 等开源库。详见安装目录的第三方声明。",
                ),
                _ => {}
            }
        }
        if self.store.s != before {
            if !matches!(id, "undo" | "redo") && group(&before) != group(&self.store.s) {
                if self.ui.page == 0 && self.ui.guide.is_none() {
                    self.ui.undo.push(group(&before));
                    if self.ui.undo.len() > 30 {
                        self.ui.undo.remove(0);
                    }
                } else {
                    self.ui.undo.clear()
                }
                self.ui.redo.clear();
            }
            self.changed(true)
        } else {
            self.draw_settings();
            self.schedule()
        }
    }
    fn key(&mut self, v: VIRTUAL_KEY) {
        let ctrl = down(VK_CONTROL);
        if self.ui.keys {
            if v == VK_ESCAPE {
                self.action("cancel");
                return;
            }
            let k = match v.0 {
                48..=57 => v.0 - 48 + 34,
                65..=90 => v.0 - 65 + 44,
                112..=135 if v.0 != 123 => v.0 - 112 + 90,
                _ => return,
            };
            let mods = (ctrl as u32) * 2
                + down(VK_MENU) as u32
                + 4 * down(VK_SHIFT) as u32
                + 8 * (down(VK_LWIN) || down(VK_RWIN)) as u32;
            if mods == 0 && k < 90 {
                return;
            }
            self.store.s["RevealHotkeyModifiers"] = mods.into();
            self.store.s["RevealHotkeyKey"] = k.into();
            self.ui.keys = false;
            self.changed(true);
            return;
        }
        if self.ui.editor.is_some() || self.ui.search {
            if v == VK_ESCAPE {
                self.ui.editor = None;
                self.ui.search = false;
                self.ui.query.clear();
                self.ui.scroll = 0.;
                self.draw_settings();
                return;
            }
            if v == VK_RETURN {
                let id = if self.ui.editor.is_some() {
                    "accept".into()
                } else {
                    self.ui.selected()
                };
                self.action(&id);
                return;
            }
            if v == VK_BACK {
                self.input(None)
            }
            if ctrl && v == VK_V {
                self.input(Some(&paste(self.prefs)))
            }
            if ctrl
                && v == VK_A
                && let Some(e) = &mut self.ui.editor
            {
                e.select = true;
                self.draw_settings()
            }
            if self.ui.editor.is_none() {
                match v {
                    VK_UP => self.ui.step(-1),
                    VK_DOWN => self.ui.step(1),
                    _ => return,
                }
                self.draw_settings()
            }
            return;
        }
        if matches!(v, VK_DOWN | VK_UP | VK_NEXT | VK_PRIOR) {
            self.ui.wheel(match v {
                VK_UP => 1.,
                VK_DOWN => -1.,
                VK_NEXT => -7.,
                _ => 7.,
            });
            self.draw_settings();
            return;
        }
        if v == VK_ESCAPE {
            self.hide_settings()
        }
        if ctrl && self.ui.guide.is_none() {
            match v {
                VK_F => self.action("search"),
                VK_Z => self.action("undo"),
                VK_Y => self.action("redo"),
                _ => {}
            }
        }
    }
    fn input(&mut self, text: Option<&str>) {
        let dst = if let Some(e) = &mut self.ui.editor {
            if e.select {
                e.value.clear();
                e.select = false;
            }
            &mut e.value
        } else if self.ui.search {
            self.ui.index = 0;
            self.ui.scroll = 0.;
            &mut self.ui.query
        } else {
            return;
        };
        if let Some(s) = text {
            if dst.len() < 4096 {
                dst.push_str(s)
            }
        } else {
            dst.pop();
        }
        self.draw_settings()
    }
    pub fn setting_event(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        let Some(c) = &self.view else { return false };
        let (x, y) = pos(self.prefs, c.dpi);
        match msg {
            WM_MOUSEMOVE => {
                let id = self.ui.hit(x, y);
                if self.ui.hover != id {
                    self.ui.hover = id;
                    self.draw_settings()
                }
            }
            WM_LBUTTONDOWN => {
                let id = self.ui.hit(x, y);
                if id.is_empty() && y < 60. && self.ui.editor.is_none() {
                    unsafe {
                        let p = os::cursor();
                        let _ = PostMessageW(
                            Some(self.prefs),
                            DRAG,
                            WPARAM(0),
                            LPARAM(((p.x as u16 as u32) | ((p.y as u32) << 16)) as isize),
                        );
                    }
                } else {
                    self.action(&id)
                }
            }
            WM_MOUSEWHEEL => {
                if self.ui.editor.is_none() {
                    self.ui.wheel((w.0 >> 16) as i16 as f32 / 120.);
                    self.draw_settings()
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if w.0 != VK_F4.0 as usize => {
                self.key(VIRTUAL_KEY(w.0 as u16))
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(w.0 as u32)
                    && !ch.is_control()
                {
                    self.input(Some(&ch.to_string()))
                }
            }
            WM_DPICHANGED => unsafe {
                let r = *(l.0 as *const RECT);
                let dpi = (w.0 & 65535) as f32 / 96.;
                let _ = SetWindowPos(
                    self.prefs,
                    None,
                    r.left,
                    r.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                self.view = Canvas::new((900. * dpi) as _, (642. * dpi) as _, dpi)
                    .map_err(log)
                    .ok();
                self.draw_settings();
            },
            _ => return false,
        }
        true
    }
}
