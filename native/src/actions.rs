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
    fn settings_canvas(
        &mut self,
        suggested: RECT,
        dpi: f32,
        center: bool,
    ) -> windows_core::Result<()> {
        let anchor = POINT {
            x: suggested.left + (suggested.right - suggested.left) / 2,
            y: suggested.top + (suggested.bottom - suggested.top) / 2,
        };
        let (area, _) = self.menu_screen(anchor);
        let available_w = area.right - area.left;
        let available_h = area.bottom - area.top;
        let dpi = dpi
            .min((available_w - 12).max(1) as f32 / 900.)
            .min((available_h - 12).max(1) as f32 / 642.);
        let w = (900. * dpi).round() as i32;
        let h = (642. * dpi).round() as i32;
        let point = if center {
            POINT {
                x: area.left + (available_w - w) / 2,
                y: area.top + (available_h - h) / 2,
            }
        } else {
            POINT {
                x: suggested
                    .left
                    .clamp(area.left, (area.right - w).max(area.left)),
                y: suggested
                    .top
                    .clamp(area.top, (area.bottom - h).max(area.top)),
            }
        };
        let canvas = Canvas::new(w.max(1), h.max(1), dpi)?;
        unsafe {
            SetWindowPos(
                self.prefs,
                None,
                point.x,
                point.y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
        }
        self.view = Some(canvas);
        Ok(())
    }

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
            self.ui.stop_motion();
            let opening = self.view.is_none() || self.settings_closing();
            if self.view.is_none() {
                let r = self.screen;
                let dpi = GetDpiForWindow(self.bar).max(96) as f32 / 96.;
                if let Err(e) = self.settings_canvas(r, dpi, true) {
                    log(e);
                    os::notice(
                        self.bar,
                        "设置界面未能初始化。请查看数据目录下的 YukiDesk.log。",
                    );
                    return;
                }
            }
            if opening {
                self.begin_settings_motion(false);
            }
            self.configure();
            self.draw_settings();
            self.schedule();
            if !self.store.isolated || IsWindowVisible(self.bar).as_bool() {
                let _ = ShowWindow(self.prefs, SW_SHOW);
                let _ = SetForegroundWindow(self.prefs);
                let _ = SetFocus(Some(self.prefs));
            }
        }
    }
    fn complete_guide(&mut self) {
        if self.ui.guide.is_some()
            && let Err(e) = fs::write(
                self.store.dir.join("setup-wizard-seen"),
                env!("CARGO_PKG_VERSION"),
            )
        {
            log(e);
        }
        self.hide_settings();
    }
    fn settings_closing(&self) -> bool {
        self.prefs_motion.as_ref().is_some_and(|m| m.closing)
    }
    fn begin_settings_motion(&mut self, closing: bool) {
        self.prefs_motion = window_motion::WindowMotion::begin(
            self.prefs_motion.as_ref(),
            os::bounds(self.prefs),
            closing,
            self.s.num("AnimationDurationMs"),
        );
    }
    pub fn hide_settings(&mut self) {
        if self.view.is_none() || self.settings_closing() {
            return;
        }
        self.ui.stop_motion();
        self.ui.focus_changed(false);
        self.ui.search = false;
        self.ui.editor = None;
        self.ui.picker = None;
        if self.ui.guide.is_some() {
            self.ui.page = 0;
        }
        self.ui.guide = None;
        self.ui.undo.clear();
        self.ui.redo.clear();
        self.ui.keys = false;
        self.begin_settings_motion(true);
        if self.prefs_motion.is_some() {
            self.present_settings();
        } else {
            self.finish_hide_settings();
        }
        self.schedule();
    }
    fn finish_hide_settings(&mut self) {
        unsafe {
            let _ = ShowWindow(self.prefs, SW_HIDE);
        }
        self.prefs_motion = None;
        self.view = None;
        self.configure();
    }
    pub fn draw_settings(&mut self) {
        if self.settings_closing() {
            return;
        }
        if let Some(c) = &mut self.view {
            self.ui.status.clone_from(&self.jobs.status);
            self.ui.note.clone_from(&self.jobs.note);
            c.theme(os::dark(self.store.s.num("SettingsThemeMode")));
            if let Err(e) = self.ui.render(c, &self.store.s, &self.folders) {
                log(e);
                self.ui.stop_motion();
                return;
            }
            self.ui.sync_input(self.prefs, false);
            self.present_settings()
        }
    }
    pub fn animate_settings(&mut self) {
        let Some(c) = &self.view else { return };
        if self.settings_closing() || !self.ui.needs_frame() {
            self.present_settings();
            return;
        }
        if !self.ui.animating() {
            self.draw_settings();
            return;
        }
        if let Err(e) = self.ui.next_frame(c) {
            log(e);
            self.ui.stop_motion();
            self.draw_settings();
            return;
        }
        self.present_settings()
    }
    fn present_settings(&mut self) {
        let Some(c) = &self.view else { return };
        let (position, alpha) = if let Some(motion) = &mut self.prefs_motion {
            let (position, alpha, done) = motion.frame(Instant::now(), c.dpi);
            if done {
                if motion.closing {
                    self.finish_hide_settings();
                    return;
                }
                self.prefs_motion = None;
            }
            (position, alpha)
        } else {
            let r = os::bounds(self.prefs);
            (
                POINT {
                    x: r.left,
                    y: r.top,
                },
                255,
            )
        };
        if let Err(e) = c.present(self.prefs, position, alpha) {
            log(e)
        }
    }
    fn manage(&mut self, id: &str, v: Option<&str>, choice: Option<&str>) {
        if let Some((title, value)) =
            manage::run(self.prefs, id, &mut self.store.s, &self.folders, v, choice)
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
            self.manage(id, Some(val), None)
        }
    }
    pub fn action(&mut self, id: &str) {
        if id.is_empty() {
            return;
        }
        let millis = self.s.num("AnimationDurationMs");
        if id == "pickerBack" {
            self.ui.close_picker(millis);
            self.draw_settings();
            self.schedule();
            return;
        }
        if let Some(index) = id.strip_prefix("pick:") {
            if let Some((original, value)) =
                index.parse().ok().and_then(|i| self.ui.pick(i, millis))
            {
                self.apply_action(&original, Some(&value));
            }
            return;
        }
        let page = settings::Picker::for_setting(id, &self.store.s, &self.audio)
            .or_else(|| manage::picker(id, &self.store.s, &self.folders))
            .or_else(|| self.jobs.picker(id));
        if let Some(page) = page {
            self.ui.open_picker(page, millis);
            self.draw_settings();
            self.schedule();
            return;
        }
        let target = match id {
            "next" => self.ui.guide.map(|v| v + 1),
            "back" => self.ui.guide.map(|v| v.saturating_sub(1)),
            _ => id
                .strip_prefix("page:")
                .or_else(|| id.strip_prefix("preview:"))
                .or_else(|| id.strip_prefix("step:"))
                .and_then(|s| s.split(':').next()?.parse().ok()),
        };
        if let Some(target) = target
            && self.view.is_some()
        {
            self.ui.transition(target, millis);
        } else {
            self.ui.anim = None
        }
        self.apply_action(id, None);
    }

    fn apply_action(&mut self, id: &str, choice: Option<&str>) {
        let h = self.prefs;
        let before = self.store.s.clone();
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
            self.manage(id, None, choice)
        } else if let Some(value) = choice
            && !matches!(id, "pawn" | "update")
        {
            settings::Picker::apply(id, value, s);
        } else {
            match id {
                "search" => self.ui.focus_search(),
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
                        self.complete_guide();
                        return;
                    }
                    self.ui.guide = Some(if id == "next" {
                        i + 1
                    } else {
                        i.saturating_sub(1)
                    });
                    self.ui.go(1)
                }
                "skip" => {
                    self.complete_guide();
                    return;
                }
                "close" => {
                    self.hide_settings();
                    return;
                }
                "hotkey" => self.ui.keys = true,
                "folderView:0" => s["FolderCompact"] = false.into(),
                "folderView:1" => s["FolderCompact"] = true.into(),
                "folderView" => s["FolderCompact"] = (!s.yes("FolderCompact")).into(),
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
                "pawn" => self.jobs.pawn(h, choice),
                "update" => {
                    if self.jobs.update(h, choice) {
                        unsafe { PostQuitMessage(0) }
                    }
                }
                "data" => os::open(&self.store.dir.to_string_lossy()),
                "repo" => os::open("https://github.com/Akiyuki1130/YukiDesk"),
                "site" => os::open("https://akiyuki.cn/post/yukidesk-desktop-bar"),
                "license" => os::notice(
                    h,
                    "YukiDesk\n\n拼音数据来自 Unicode Unihan 17.0.0。\nAMDFamily17 来自 PawnIO.Modules，适用 LGPL-2.1。\n使用 windows-rs、serde_json 等开源库。详见安装目录的第三方声明。",
                ),
                _ => {}
            }
        }
        if self.store.s != before {
            self.ui.track_switches(&before, &self.store.s);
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
        if let Some(picker) = &mut self.ui.picker {
            self.ui.hover.clear();
            if let Some(action) = picker.key(v) {
                self.action(&action);
            } else {
                self.draw_settings();
            }
            return;
        }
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
            let key = k as i32;
            if self.s.num("RevealHotkeyModifiers") == mods as i32
                && self.s.num("RevealHotkeyKey") == key
            {
                self.ui.keys = false;
                self.draw_settings();
                return;
            }
            if !self.store.isolated && !os::hotkey_available(self.bar, mods, key) {
                os::notice(
                    self.prefs,
                    "这个组合键已被系统或其他应用占用。请选择其他组合键。",
                );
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
            if ctrl && v == VK_V {
                self.ui.insert(&paste(self.prefs));
                self.draw_settings();
                return;
            }
            if self.ui.input_key(v, ctrl, down(VK_SHIFT)) {
                self.draw_settings();
                return;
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
    pub fn setting_event(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        if self.settings_closing() {
            return matches!(msg,
                WM_MOUSEFIRST..=WM_MOUSELAST | WM_KEYFIRST..=WM_KEYLAST |
                WM_IME_CHAR | WM_NCLBUTTONDOWN | WM_SYSCOMMAND);
        }
        let Some(c) = &self.view else {
            return msg == WM_NCLBUTTONDOWN;
        };
        match msg {
            WM_NCLBUTTONDOWN | WM_ENTERSIZEMOVE => {
                // 从当前屏幕位置开始系统拖动，后续帧不再将窗口拉回原点。
                if self.prefs_motion.take().is_some() {
                    self.present_settings();
                    self.schedule();
                }
                return false;
            }
            WM_MOUSEMOVE => {
                let (x, y) = pos(self.prefs, c.dpi);
                let id = self.ui.hit(x, y);
                if self.ui.hover != id {
                    if let Some(picker) = &mut self.ui.picker {
                        picker.clear_focus();
                    }
                    self.ui.hover = id;
                    self.draw_settings()
                }
            }
            WM_LBUTTONDOWN => {
                let (x, y) = pos(self.prefs, c.dpi);
                let id = self.ui.hit(x, y);
                if matches!(id.as_str(), "search" | "edit") {
                    self.ui.close_picker(0);
                    self.ui.stop_motion();
                    self.ui.click_text(c, x);
                    self.draw_settings();
                    self.schedule();
                } else if id.is_empty() && y < 60. && self.ui.editor.is_none() {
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
                    self.ui.stop_motion();
                    self.ui.wheel((w.0 >> 16) as i16 as f32 / 120.);
                    self.draw_settings()
                }
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                if self.ui.typing() {
                    self.ui.focus_changed(msg == WM_SETFOCUS);
                    self.draw_settings()
                }
                return false;
            }
            WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION | WM_IME_NOTIFY => {
                self.ui.ime(self.prefs, msg, w.0);
                return false;
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if w.0 != VK_F4.0 as usize && !self.ui.composing() => {
                self.key(VIRTUAL_KEY(w.0 as u16))
            }
            WM_CHAR | WM_IME_CHAR if self.ui.typing() => {
                if self.ui.character(w.0 as u16) {
                    self.draw_settings()
                }
            }
            WM_DPICHANGED => unsafe {
                self.prefs_motion = None;
                self.ui.stop_motion();
                let r = *(l.0 as *const RECT);
                let dpi = (w.0 & 65535) as f32 / 96.;
                if let Err(e) = self.settings_canvas(r, dpi, false) {
                    log(e);
                }
                self.draw_settings();
                self.schedule();
            },
            _ => return false,
        }
        true
    }
}
