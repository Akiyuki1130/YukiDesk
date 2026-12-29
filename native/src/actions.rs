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
    let mut obj = serde_json::Map::new();
    for k in MODS {
        obj.insert(k.into(), s[k].clone());
    }
    for k in [
        "BarLayout",
        "CombinePerfModules",
        "ShowClock",
        "TimeOnRight",
        "ShowSeconds",
        "ShowDate",
        "ShowWeekday",
        "ShowClockHolidays",
        "AmbientVolume",
        "SecondTimeZoneId",
        "ShowSpectrum",
        "SpectrumStyle",
        "SpectrumIdleAnimation",
        "ShowBattery",
        "PreferredMediaSource",
        "ClipboardHistoryEnabled",
        "CpuAlertTemp",
        "MonitorGpuLuid",
        "CopyOnFolderDrop",
        "FolderCompact",
        "SingleClickSelect",
        "TrackRecentDesktopTargets",
        "RevealOnTopEdge",
        "RevealEdgeDwellMs",
        "RevealWithHotkey",
        "RevealHotkeyKey",
        "RevealHotkeyModifiers",
        "RevealDurationSeconds",
        "RevealOnPointerScreen",
        "RevealDisplayName",
        "EdgeExcludedApps",
        "ReserveDesktopSpace",
        "DesktopSpaceHeight",
        "EcoWhenCovered",
        "HoverCloseDelayMs",
        "AnimationDurationMs",
        "WallpaperFadeDurationMs",
        "GlassMaxFps",
        "ShowInScreenCapture",
        "WallpaperOnlyCapture",
        "FreezePanelGlass",
        "BarDisplayMode",
        "SyncDirectory",
        "SpotlightEnabled",
        "MicMuteHotkeyEnabled",
        "GpuAccel",
        "SettingsThemeMode",
        "ThemePreset",
        "AccentSource",
        "BarStyle",
        "CapsuleRadius",
        "BarDensity",
        "UiFontFamily",
        "PillMaterial",
        "GlassStyle",
        "GlassFrost",
        "Scale",
        "ThemeColor",
        "ThemeTextColor",
        "ThemeOpacity",
        "BorderEnabled",
        "BorderColor",
        "BorderThickness",
        "BorderOpacity",
        "BarBgColor",
        "BarBgOpacity",
        "GlassBlurRadius",
        "GlassOpacity",
        "GlassTintOpacity",
        "GlassGapFill",
        "GlassRim",
        "GlassRefraction",
        "GlassChroma",
        "GlassTint",
        "FollowCapsuleBackground",
    ] {
        obj.insert(k.into(), s[k].clone());
    }
    Value::Object(obj)
}
fn restore(s: &mut Value, v: &Value) {
    if let Some(map) = v.as_object() {
        for (k, val) in map {
            s[k] = val.clone();
        }
    } else {
        for (i, k) in MODS.iter().enumerate() {
            s[*k] = v[i].clone()
        }
    }
}
fn limits(k: &str) -> (f64, f64, bool) {
    match k {
        "AmbientVolume" => (0., 100., true),
        "CpuAlertTemp" => (50., 105., true),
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
/// 在保持原色相的前提下，沿着更亮或更暗两个方向微调明度/饱和度，使与 `pair_rgb` 的对比度达到 `target`（默认 4.5:1）。
fn calibrate_against(cur: u32, pair_rgb: u32, target: f32) -> u32 {
    if draw::wcag_contrast(cur, pair_rgb) >= target {
        return cur;
    }
    let (h, s, v) = draw::rgb_to_hsv(cur);
    let search_dir = |brighter: bool| -> Option<(u32, f32)> {
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        let sample = |t: f32| -> u32 {
            if brighter {
                // 先提明度至 1.0，再适度降饱和趋向白
                let nv = v + (1. - v) * (t * 1.4).min(1.);
                let ns = s * (1. - ((t - 0.55).max(0.) / 0.45));
                draw::hsv_to_rgb(h, ns.clamp(0., 1.), nv.clamp(0., 1.))
            } else {
                let nv = v * (1. - t);
                let ns = (s + (1. - s) * 0.25 * t).clamp(0., 1.);
                draw::hsv_to_rgb(h, ns, nv.clamp(0., 1.))
            }
        };
        let end_rgb = sample(1.0);
        if draw::wcag_contrast(end_rgb, pair_rgb) < target {
            return None;
        }
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            if draw::wcag_contrast(sample(mid), pair_rgb) >= target {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Some((sample(hi), hi))
    };
    match (search_dir(true), search_dir(false)) {
        (Some((c1, d1)), Some((c2, d2))) => {
            if d1 <= d2 {
                c1
            } else {
                c2
            }
        }
        (Some((c1, _)), None) => c1,
        (None, Some((c2, _))) => c2,
        (None, None) => {
            if draw::wcag_contrast(0xffffff, pair_rgb) >= draw::wcag_contrast(0x000000, pair_rgb) {
                0xffffff
            } else {
                0x000000
            }
        }
    }
}
/// 大小写不敏感地对敏感环境变量（含 JSON 双反斜杠转义形式）做脱敏替换。
fn replace_ascii_ci(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || needle.len() > input.len() {
        return input.to_owned();
    }
    let hay_lower = input.to_lowercase();
    let needle_lower = needle.to_lowercase();
    if hay_lower.len() != input.len() {
        return input.replace(needle, replacement);
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(pos) = hay_lower[cursor..].find(&needle_lower) {
        let abs = cursor + pos;
        if input.is_char_boundary(abs) && input.is_char_boundary(abs + needle.len()) {
            out.push_str(&input[cursor..abs]);
            out.push_str(replacement);
            cursor = abs + needle.len();
        } else {
            break;
        }
    }
    out.push_str(&input[cursor..]);
    out
}
fn redact_env_tokens(mut text: String) -> String {
    for (var, placeholder) in [
        ("OneDriveCommercial", "%OneDriveCommercial%"),
        ("OneDriveConsumer", "%OneDrive%"),
        ("OneDrive", "%OneDrive%"),
        ("USERPROFILE", "%USERPROFILE%"),
        ("COMPUTERNAME", "%COMPUTERNAME%"),
        ("USERNAME", "%USERNAME%"),
    ] {
        if let Ok(val) = std::env::var(var)
            && val.len() >= 2
        {
            let escaped = val.replace('\\', "\\\\");
            if escaped != val {
                text = replace_ascii_ci(&text, &escaped, placeholder);
            }
            text = replace_ascii_ci(&text, &val, placeholder);
        }
    }
    text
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
        let base_w = self.store.s.dec("SettingsWidth").clamp(780., 1600.);
        let base_h = self.store.s.dec("SettingsHeight").clamp(624., 1100.);
        let dpi = dpi
            .min((available_w - 12).max(1) as f32 / base_w)
            .min((available_h - 12).max(1) as f32 / base_h);
        let w = (base_w * dpi).round() as i32;
        let h = (base_h * dpi).round() as i32;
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
    fn cancel_drags(&mut self) {
        let had = self.ui.slider_drag.take().is_some()
            | self.ui.scroll_drag.take().is_some()
            | self.ui.resize_drag.take().is_some()
            | self.ui.color_drag.take().is_some();
        if had {
            unsafe {
                if GetCapture() == self.prefs {
                    let _ = ReleaseCapture();
                }
            }
        }
    }
    fn close_editor(&mut self) {
        self.cancel_drags();
        self.ui.editor = None;
        self.ui.keys = false;
        if self.ui.search {
            self.ui.focus_search_end();
        }
    }
    fn promote_custom_glass_if_needed(&mut self, key: &str) {
        if matches!(
            key,
            "GlassBlurRadius"
                | "GlassTintOpacity"
                | "GlassRim"
                | "GlassRefraction"
                | "GlassChroma"
                | "GlassTint"
        ) && self.store.s.num("PillMaterial") == 4
            && self.store.s.num("GlassStyle") != 2
        {
            self.store.s["GlassStyle"] = 2.into();
            self.s["GlassStyle"] = 2.into();
            self.ui.notify("已切换为自定义液态玻璃样式");
        }
    }
    pub fn hide_settings(&mut self) {
        if self.view.is_none() || self.settings_closing() {
            return;
        }
        self.cancel_drags();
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
            self.present_settings(false);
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
        self.ui.clear_preview_cache();
        settings::clear_scenery_cache();
        self.configure();
    }
    pub fn draw_settings(&mut self) {
        if self.settings_closing() {
            return;
        }
        if let Some(c) = &mut self.view {
            self.ui.status.clone_from(&self.jobs.status);
            self.ui.note.clone_from(&self.jobs.note);
            apply_canvas_theme(c, &self.store.s);
            if let Err(e) = self.ui.render(c, &self.store.s, &self.folders) {
                log(e);
                self.ui.stop_motion();
                return;
            }
            self.ui.sync_input(self.prefs, false);
            self.present_settings(true)
        }
    }
    pub fn animate_settings(&mut self) {
        let Some(c) = &self.view else { return };
        if self.settings_closing() || !self.ui.needs_frame() {
            self.present_settings(false);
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
        self.present_settings(true)
    }
    fn present_settings(&mut self, pixels_changed: bool) {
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
        let res = if pixels_changed {
            c.present(self.prefs, position, alpha)
        } else {
            c.reposition(self.prefs, position, alpha)
        };
        if let Err(e) = res {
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
        self.cancel_drags();
        let Some(e) = self.ui.editor.take() else {
            return;
        };
        let id = &e.id;
        let val = e.value.trim();
        let mut edited_glass_key: Option<String> = None;
        if let Some(k) = id.strip_prefix('#') {
            let (min, max, int) = limits(k);
            let Ok(n) = val.replace(',', ".").parse::<f64>() else {
                self.ui.notify("请输入有效的数字");
                self.ui.editor = Some(e);
                return;
            };
            if !(min..=max).contains(&n) || (int && n.fract() != 0.) {
                self.ui.notify(format!(
                    "请输入 {min} 到 {max} 之间的{}",
                    if int { "整数" } else { "数值" }
                ));
                self.ui.editor = Some(e);
                return;
            }
            self.store.s[k] = if int {
                Value::from(n as i64)
            } else {
                Value::from(n)
            };
            edited_glass_key = Some(k.to_owned());
        } else if let Some(k) = id.strip_prefix('$') {
            let t = val.trim_start_matches('#');
            if t.len() != 6 || !t.bytes().all(|c| c.is_ascii_hexdigit()) {
                self.ui.notify("请输入六位颜色值，例如 #F5A57B");
                self.ui.editor = Some(e);
                return;
            }
            self.store.s[k] = format!("#{}", t.to_uppercase()).into();
            edited_glass_key = Some(k.to_owned());
        } else if id == "syncDir" {
            if !val.is_empty() && !config::is_safe_local_sync_dir(val) {
                self.ui.notify("仅支持本机盘符目录作为云同步路径，不支持网络共享路径");
                self.ui.editor = Some(e);
                return;
            }
            if !val.is_empty() && !std::path::Path::new(val).is_dir() {
                self.ui.notify("该目录不存在，请先创建或选择现有目录");
                self.ui.editor = Some(e);
                return;
            }
            self.store.s["SyncDirectory"] = val.into();
            self.ui.notify(if val.is_empty() {
                "已关闭配置云同步目录"
            } else {
                "已设置云同步目录，保存配置时将自动镜像"
            });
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
        if let Some(k) = edited_glass_key {
            self.promote_custom_glass_if_needed(&k);
        }
        if self.ui.editor.is_none() && self.ui.search {
            self.ui.focus_search_end();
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
            if k == "GpuAccel" {
                self.ui.notify("硬件加速渲染模式将在下次启动 YukiDesk 时生效");
            }
        } else if let Some(k) = id.strip_prefix('#') {
            let (min, max, _) = limits(k);
            self.ui.edit(
                id,
                &format!("输入数值    {min} – {max}"),
                &s.dec(k).to_string(),
            )
        } else if let Some(k) = id.strip_prefix('$') {
            self.ui.edit(id, "颜色    #RRGGBB", s.str(k))
        } else if let Some(swatch) = id.strip_prefix("swatch:") {
            let mut msg = None;
            if let Some(e) = self.ui.editor.as_mut() {
                if swatch == "wallpaper" {
                    if let Some(rgb) = crate::glass::wallpaper_dominant_color() {
                        e.value = format!("#{:06X}", rgb & 0xffffff);
                        msg = Some(format!("已吸取桌面壁纸主色 {}", e.value));
                    } else {
                        msg = Some("当前未检测到桌面壁纸".into());
                    }
                } else if swatch == "calibrate" {
                    let cur = u32::from_str_radix(e.value.trim().trim_start_matches('#'), 16)
                        .unwrap_or(0xffb995);
                    let pair_rgb = if e.id == "$ThemeTextColor" {
                        s.rgb("ThemeColor")
                    } else {
                        s.rgb("ThemeTextColor")
                    };
                    let calibrated = calibrate_against(cur, pair_rgb, 4.5);
                    e.value = format!("#{:06X}", calibrated & 0xffffff);
                    let ratio = draw::wcag_contrast(calibrated, pair_rgb);
                    msg = Some(format!("已按 WCAG 对比度校准为 {} ({ratio:.1}:1)", e.value));
                } else {
                    e.value = swatch.to_owned();
                }
            }
            self.ui.focus_editor_end();
            if let Some(m) = msg {
                self.ui.notify(m);
            }
        } else if let Some(rest) = id.strip_prefix("qlayout:") {
            if let Some((mod_id, op)) = rest.split_once(':') {
                settings::Picker::apply(&format!("layout:{mod_id}:"), op, s);
                self.ui.notify("已更新顶栏布局");
            }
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
                "clearSearch" => {
                    self.ui.query.clear();
                    self.ui.scroll = 0.;
                    self.ui.index = 0;
                }
                "previewBg" => {
                    self.ui.preview_real_wp = !self.ui.preview_real_wp;
                }
                "toggleAdvancedGlass" => {
                    self.ui.advanced_glass = !self.ui.advanced_glass;
                }
                "resetPage" => {
                    let def = config::defaults(&self.store.root);
                    let keys: &[&str] = match self.ui.page {
                        1 => &[
                            "RevealOnTopEdge",
                            "RevealEdgeDwellMs",
                            "EdgeExcludedApps",
                            "RevealWithHotkey",
                            "RevealHotkeyKey",
                            "RevealHotkeyModifiers",
                            "RevealDurationSeconds",
                            "RevealOnPointerScreen",
                            "RevealDisplayName",
                            "ReserveDesktopSpace",
                            "DesktopSpaceHeight",
                            "EcoWhenCovered",
                            "HoverCloseDelayMs",
                            "AnimationDurationMs",
                            "ShowInScreenCapture",
                            "WallpaperOnlyCapture",
                            "FreezePanelGlass",
                            "BarDisplayMode",
                            "SyncDirectory",
                            "SpotlightEnabled",
                            "MicMuteHotkeyEnabled",
                            "GpuAccel",
                        ],
                        2 => &[
                            "SettingsThemeMode",
                            "ThemePreset",
                            "AccentSource",
                            "BarStyle",
                            "CapsuleRadius",
                            "BarDensity",
                            "UiFontFamily",
                            "PillMaterial",
                            "Scale",
                            "FollowCapsuleBackground",
                            "GlassStyle",
                            "GlassFrost",
                            "ThemeTextColor",
                            "ThemeColor",
                            "ThemeOpacity",
                            "BorderEnabled",
                            "BorderColor",
                            "BorderThickness",
                            "BorderOpacity",
                            "BarBgColor",
                            "BarBgOpacity",
                            "GlassBlurRadius",
                            "GlassOpacity",
                            "GlassTintOpacity",
                            "GlassGapFill",
                            "GlassRim",
                            "GlassRefraction",
                            "GlassChroma",
                            "GlassMaxFps",
                            "WallpaperFadeDurationMs",
                            "GlassTint",
                        ],
                        3 => &[
                            "CopyOnFolderDrop",
                            "FolderCompact",
                            "ShowFolders",
                            "SingleClickSelect",
                        ],
                        4 => &["ShowFavorites", "TrackRecentDesktopTargets"],
                        5 => &["BarLayout", "CombinePerfModules", "ShowClock", "TimeOnRight"],
                        6 => &[
                            "ShowSeconds",
                            "ShowDate",
                            "ShowWeekday",
                            "ShowClockHolidays",
                            "AmbientVolume",
                            "SecondTimeZoneId",
                            "MonitorGpuLuid",
                            "ShowSpectrum",
                            "SpectrumStyle",
                            "SpectrumIdleAnimation",
                            "ShowBattery",
                            "PreferredMediaSource",
                            "ClipboardHistoryEnabled",
                            "CpuAlertTemp",
                        ],
                        _ => &[],
                    };
                    for k in keys {
                        s[*k] = def[*k].clone();
                    }
                    config::normalize(s, &self.store.root);
                    self.ui.notify("已恢复本页默认设置（Ctrl+Z 可撤销）");
                }
                "cancel" => self.close_editor(),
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
                "syncDir" => {
                    if let Some(dir) = os::select(h, true, false) {
                        let path = dir.to_string_lossy().into_owned();
                        if !config::is_safe_local_sync_dir(&path) {
                            self.ui.notify("仅支持本机盘符目录，不支持网络共享路径");
                        } else {
                            s["SyncDirectory"] = path.into();
                            self.ui.notify("已绑定配置云同步目录，保存时自动镜像");
                        }
                    } else if !s.str("SyncDirectory").is_empty() {
                        self.ui.edit(
                            id,
                            "配置云同步目录    清空内容并保存可关闭同步",
                            s.str("SyncDirectory"),
                        );
                    }
                }
                "exportDiag" => {
                    if let Some(mut dst) =
                        os::select_with_name(h, false, true, "YukiDesk-diagnostics.json")
                    {
                        if dst.extension().is_none() {
                            dst.set_extension("json");
                        }
                        let redacted = redact_diagnostics(&self.store.s);
                        let mons: Vec<Value> = os::monitors()
                            .into_iter()
                            .map(|(name, r)| {
                                json!({
                                    "device": name,
                                    "rect": [r.left, r.top, r.right, r.bottom],
                                    "dpi": os::dpi_for_rect(r),
                                })
                            })
                            .collect();
                        let report = json!({
                            "version": env!("CARGO_PKG_VERSION"),
                            "arch": std::env::consts::ARCH,
                            "gpuBackend": render_gpu::backend_status(),
                            "dcompActive": self.bar_dcomp.is_some(),
                            "monitors": mons,
                            "perf": {
                                "barPaints": draw::perf::BAR_PAINTS.load(std::sync::atomic::Ordering::Relaxed),
                                "bitmapCreates": draw::perf::BITMAP_CREATES.load(std::sync::atomic::Ordering::Relaxed),
                                "bitmapHits": draw::perf::BITMAP_HITS.load(std::sync::atomic::Ordering::Relaxed),
                                "ulwFull": draw::perf::ULW_FULL.load(std::sync::atomic::Ordering::Relaxed),
                                "ulwRepos": draw::perf::ULW_REPOS.load(std::sync::atomic::Ordering::Relaxed),
                            },
                            "settings": redacted,
                        });
                        let body = redact_env_tokens(
                            serde_json::to_string_pretty(&report).unwrap_or_default(),
                        );
                        match fs::write(&dst, body) {
                            Ok(()) => self.ui.notify("已导出脱敏诊断报告"),
                            Err(e) => os::notice(h, &format!("导出诊断报告失败：\n{e}")),
                        }
                    }
                }
                "gpuInfo" => {
                    os::copy_text(h, &render_gpu::backend_status());
                    self.ui.notify("已复制图形渲染后端信息");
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
                "data" => {
                    let _ = self.open_target(self.store.dir.to_string_lossy().into_owned(), false);
                }
                "repo" => {
                    let _ = self.open_target("https://github.com/Akiyuki1130/YukiDesk".into(), false);
                }
                "site" => {
                    let _ = self.open_target("https://akiyuki.cn/post/yukidesk-desktop-bar".into(), false);
                }
                "license" => os::notice(
                    h,
                    "YukiDesk\n\n拼音数据来自 Unicode Unihan 17.0.0。\nAMDFamily17 来自 PawnIO.Modules，适用 LGPL-2.1。\n环境音素材来自 Blanket / Freesound / SoundBible（CC BY 4.0 / Public Domain / CC0）。\n使用 windows-rs、serde_json 等开源库。详见安装目录的第三方声明。",
                ),
                _ => {}
            }
        }
        if self.store.s != before {
            if id == "?ShowFolders"
                && self.store.s.yes("ShowFolders")
                && files::folders(&self.store.s).is_empty()
            {
                let root = self.store.s.str("StorageRoot");
                if !std::path::Path::new(root).is_dir() {
                    self.ui
                        .notify("小文件夹存储目录不存在，请在「小文件夹」中重新选择或新建");
                } else {
                    self.ui
                        .notify("当前存储目录下暂无子文件夹，请在「小文件夹」中新建或直连目录");
                }
            }
            self.ui.track_switches(&before, &self.store.s);
            if !matches!(id, "undo" | "redo") && group(&before) != group(&self.store.s) {
                if self.ui.guide.is_none() {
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
            if matches!(
                id,
                "manage:new" | "manage:root" | "manage:connect"
            ) || id.starts_with("manage:folder:")
                || id.starts_with("manage:linked:")
            {
                self.list();
            }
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
                if self.ui.editor.is_some() {
                    self.close_editor();
                } else {
                    self.ui.search = false;
                    self.ui.query.clear();
                    self.ui.scroll = 0.;
                }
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
            if ctrl && v == VK_C {
                if let Some(text) = self.ui.selected_text() {
                    os::copy_text(self.prefs, &text);
                }
                return;
            }
            if ctrl && v == VK_X {
                if let Some(text) = self.ui.cut_selected() {
                    os::copy_text(self.prefs, &text);
                    self.draw_settings();
                }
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
    fn preview_slider_at(
        &mut self,
        key: &str,
        track_x: f32,
        track_w: f32,
        start_val: f64,
        start_x: f32,
        mouse_x: f32,
    ) {
        let Some((min, max, is_int)) = settings::slider_spec(key) else {
            return;
        };
        let mut raw = if down(VK_SHIFT) {
            // Shift 5x 精细微调模式
            let delta = ((mouse_x - start_x) / track_w.max(1.)) as f64 * (max - min) * 0.2;
            (start_val + delta).clamp(min, max)
        } else {
            let frac = ((mouse_x - track_x) / track_w.max(1.)).clamp(0., 1.) as f64;
            min + (max - min) * frac
        };
        // Scale 滑块在 1.00 / 1.25 常用档位提供轻微磁吸停靠
        if key == "Scale" && !down(VK_SHIFT) {
            for snap in [1.0, 1.25] {
                if (raw - snap).abs() <= 0.015 {
                    raw = snap;
                }
            }
        }
        let next = if is_int {
            Value::from(raw.round() as i64)
        } else {
            Value::from((raw * 100.).round() / 100.)
        };
        if self.store.s[key] != next {
            self.store.s[key] = next.clone();
            self.s[key] = next;
            self.promote_custom_glass_if_needed(key);
            self.dirty = true;
            self.multi.mark_all_dirty();
            if matches!(key, "Scale" | "DesktopSpaceHeight") {
                self.resize();
            }
            self.render_bar();
            self.draw_settings();
        }
    }

    fn update_color_picker_drag(&mut self, kind: u8, x: f32, y: f32) {
        let rect_id = if kind == 1 { "colorSV" } else { "colorHue" };
        let Some([rx, ry, rw, rh]) = self.ui.hit_rect(rect_id) else {
            return;
        };
        let Some(cur_str) = self.ui.editor.as_ref().map(|e| e.value.clone()) else {
            return;
        };
        let cur = u32::from_str_radix(cur_str.trim().trim_start_matches('#'), 16).unwrap_or(0xffb995);
        let (_, cur_s, cur_v) = draw::rgb_to_hsv(cur);
        let rgb = if kind == 1 {
            let s = ((x - rx) / rw.max(1.)).clamp(0., 1.);
            let v = (1. - (y - ry) / rh.max(1.)).clamp(0., 1.);
            draw::hsv_to_rgb(self.ui.hsv_hue, s, v)
        } else {
            let h = (((y - ry) / rh.max(1.)).clamp(0., 1.) * 359.5).clamp(0., 359.5);
            self.ui.hsv_hue = h;
            draw::hsv_to_rgb(h, cur_s.max(0.05), cur_v.max(0.1))
        };
        if let Some(e) = self.ui.editor.as_mut() {
            e.value = format!("#{:06X}", rgb & 0xffffff);
        }
        self.ui.focus_editor_end();
        self.draw_settings();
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
        let dpi = c.dpi;
        match msg {
            WM_NCLBUTTONDOWN | WM_ENTERSIZEMOVE => {
                // 从当前屏幕位置开始系统拖动，后续帧不再将窗口拉回原点。
                if self.prefs_motion.take().is_some() {
                    self.present_settings(false);
                    self.schedule();
                }
                return false;
            }
            WM_MOUSEMOVE => {
                let (x, y) = pos(self.prefs, dpi);
                if let Some((start_pt, start_w, start_h)) = self.ui.resize_drag {
                    let cur = os::cursor();
                    let r = os::bounds(self.prefs);
                    let sys_dpi = unsafe { GetDpiForWindow(self.prefs).max(96) as f32 / 96. };
                    let anchor = POINT {
                        x: r.left + (r.right - r.left) / 2,
                        y: r.top + (r.bottom - r.top) / 2,
                    };
                    let (area, _) = self.menu_screen(anchor);
                    let max_w = (((area.right - area.left - 12).max(780) as f32) / sys_dpi)
                        .clamp(780., 1600.);
                    let max_h = (((area.bottom - area.top - 12).max(624) as f32) / sys_dpi)
                        .clamp(624., 1100.);
                    let nw = (start_w + (cur.x - start_pt.x) as f32 / sys_dpi)
                        .clamp(780., max_w)
                        .round();
                    let nh = (start_h + (cur.y - start_pt.y) as f32 / sys_dpi)
                        .clamp(624., max_h)
                        .round();
                    if (self.store.s.dec("SettingsWidth") - nw).abs() >= 2.
                        || (self.store.s.dec("SettingsHeight") - nh).abs() >= 2.
                    {
                        self.store.s["SettingsWidth"] = nw.into();
                        self.store.s["SettingsHeight"] = nh.into();
                        self.s["SettingsWidth"] = nw.into();
                        self.s["SettingsHeight"] = nh.into();
                        let _ = self.settings_canvas(r, sys_dpi, false);
                        self.draw_settings();
                    }
                    return true;
                }
                if let Some(kind) = self.ui.color_drag {
                    self.update_color_picker_drag(kind, x, y);
                    return true;
                }
                if let Some((key, tx, tw, before, mut start_val, mut start_x, prev_shift)) =
                    self.ui.slider_drag.clone()
                {
                    let shift_now = down(VK_SHIFT);
                    if shift_now != prev_shift {
                        start_val = self.store.s.dec(&key) as f64;
                        start_x = x;
                        self.ui.slider_drag =
                            Some((key.clone(), tx, tw, before, start_val, start_x, shift_now));
                    }
                    self.preview_slider_at(&key, tx, tw, start_val, start_x, x);
                    return true;
                }
                if let Some((_sy, _sh, start_y, start_scroll)) = self.ui.scroll_drag {
                    let travel = self.ui.scroll_travel.max(1.);
                    let delta = (y - start_y) / travel * self.ui.max_scroll();
                    let next = (start_scroll + delta).clamp(0., self.ui.max_scroll());
                    if (next - self.ui.scroll).abs() > 0.25 {
                        self.ui.scroll = next;
                        self.draw_settings();
                    }
                    return true;
                }
                let id = self.ui.hit(x, y);
                if self.ui.hover != id {
                    if let Some(picker) = &mut self.ui.picker {
                        picker.clear_focus();
                    }
                    self.ui.hover = id;
                    self.draw_settings()
                }
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                let slider_end = self.ui.slider_drag.take();
                let had_scroll = self.ui.scroll_drag.take().is_some();
                let had_resize = self.ui.resize_drag.take().is_some();
                let had_color = self.ui.color_drag.take().is_some();
                if slider_end.is_some() || had_scroll || had_resize || had_color {
                    unsafe {
                        if GetCapture() == self.prefs {
                            let _ = ReleaseCapture();
                        }
                    }
                    if had_resize {
                        self.save_later = true;
                        self.schedule();
                        self.draw_settings();
                    } else if let Some((key, _, _, before, _, _, _)) = slider_end {
                        if before != self.store.s {
                            if group(&before) != group(&self.store.s) {
                                if self.ui.guide.is_none() {
                                    self.ui.undo.push(group(&before));
                                    if self.ui.undo.len() > 30 {
                                        self.ui.undo.remove(0);
                                    }
                                    self.ui.last_slider_click = Some((key, Instant::now()));
                                } else {
                                    self.ui.undo.clear();
                                }
                                self.ui.redo.clear();
                            }
                            self.changed(true);
                        } else {
                            self.draw_settings();
                        }
                    } else {
                        self.draw_settings();
                    }
                }
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = pos(self.prefs, dpi);
                let id = self.ui.hit(x, y);
                if let Some(key) = id.strip_prefix("slider:") {
                    let def = config::defaults(&self.store.root);
                    let merged_recent = self
                        .ui
                        .last_slider_click
                        .take()
                        .is_some_and(|(k, at)| k == key && at.elapsed() < Duration::from_millis(600));
                    if self.store.s[key] != def[key] {
                        let before = self.store.s.clone();
                        self.store.s[key] = def[key].clone();
                        if self.ui.guide.is_none() && group(&before) != group(&self.store.s) {
                            if !merged_recent || self.ui.undo.is_empty() {
                                self.ui.undo.push(group(&before));
                                if self.ui.undo.len() > 30 {
                                    self.ui.undo.remove(0);
                                }
                            }
                            self.ui.redo.clear();
                        }
                        self.ui.notify("已将该参数双击复位为默认值");
                        self.changed(true);
                    }
                    return true;
                }
            }
            WM_LBUTTONDOWN => {
                let (x, y) = pos(self.prefs, dpi);
                let id = self.ui.hit(x, y);
                if matches!(id.as_str(), "colorSV" | "colorHue") {
                    let kind = if id == "colorSV" { 1 } else { 2 };
                    self.ui.color_drag = Some(kind);
                    unsafe {
                        let _ = SetCapture(self.prefs);
                    }
                    self.update_color_picker_drag(kind, x, y);
                    return true;
                }
                if let Some(key) = id.strip_prefix("slider:") {
                    if let Some(rect) = self.ui.hit_rect(&id) {
                        let tx = rect[0] + 8.;
                        let tw = (rect[2] - 16.).max(20.);
                        let start_val = self.store.s.dec(key) as f64;
                        self.ui.slider_drag = Some((
                            key.to_owned(),
                            tx,
                            tw,
                            self.store.s.clone(),
                            start_val,
                            x,
                            down(VK_SHIFT),
                        ));
                        unsafe {
                            let _ = SetCapture(self.prefs);
                        }
                        self.preview_slider_at(key, tx, tw, start_val, x, x);
                    }
                    return true;
                }
                if id == "scrollbar" {
                    if let Some(rect) = self.ui.hit_rect("scrollbar") {
                        self.ui.scroll_drag = Some((rect[1], rect[3], y, self.ui.scroll));
                        unsafe {
                            let _ = SetCapture(self.prefs);
                        }
                    }
                    return true;
                }
                if id == "resizeCorner" {
                    // 自主鼠标捕获无冻结缩放，拖动期间顶栏频谱、时钟与动效全程保持 60fps 运转。
                    let start_w = self.store.s.dec("SettingsWidth").clamp(780., 1600.);
                    let start_h = self.store.s.dec("SettingsHeight").clamp(624., 1100.);
                    self.ui.resize_drag = Some((os::cursor(), start_w, start_h));
                    unsafe {
                        let _ = SetCapture(self.prefs);
                    }
                    return true;
                }
                if matches!(id.as_str(), "search" | "edit") {
                    self.ui.close_picker(0);
                    self.ui.stop_motion();
                    if let Some(c) = &self.view {
                        self.ui.click_text(c, x);
                    }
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
                    let delta = (w.0 >> 16) as i16 as f32 / 120.;
                    let (x, y) = pos(self.prefs, dpi);
                    let id = self.ui.hit(x, y);
                    if let Some(key) = id.strip_prefix("slider:")
                        && let Some((min, max, is_int)) = settings::slider_spec(key)
                    {
                        let step = if is_int {
                            ((max - min) / 40.).round().max(1.)
                        } else {
                            ((max - min) / 40.).max(0.01)
                        };
                        let before = self.store.s.clone();
                        let cur = self.store.s.dec(key) as f64;
                        let v = (cur + delta as f64 * step).clamp(min, max);
                        self.store.s[key] = if is_int {
                            Value::from(v.round() as i64)
                        } else {
                            Value::from((v * 100.).round() / 100.)
                        };
                        if self.store.s != before {
                            self.promote_custom_glass_if_needed(key);
                            if self.ui.guide.is_none() && group(&before) != group(&self.store.s) {
                                self.ui.undo.push(group(&before));
                                if self.ui.undo.len() > 30 {
                                    self.ui.undo.remove(0);
                                }
                                self.ui.redo.clear();
                            }
                            self.changed(true);
                        }
                        return true;
                    }
                    self.ui.stop_motion();
                    self.ui.wheel(delta);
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

/// 导出脱敏诊断报告的配置快照：严格操作 `Settings` 子对象及 `Presets` 列表，绝不遗漏顶层外包结构。
pub(crate) fn redact_diagnostics(s: &Value) -> Value {
    let mut redacted = config::export(s, false);
    if let Some(map) = redacted["Settings"].as_object_mut() {
        for key in ["SyncDirectory", "WeatherCity"] {
            if map
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
            {
                map.insert(key.into(), json!("<redacted>"));
            }
        }
        for key in [
            "EdgeExcludedApps",
            "AppScenes",
            "Todos",
            "Countdowns",
            "PluginSettings",
        ] {
            if let Some(v) = map.get(key) {
                let count = v
                    .as_array()
                    .map(|a| a.len())
                    .or_else(|| v.as_object().map(|o| o.len()))
                    .unwrap_or(0);
                map.insert(key.into(), json!(format!("<redacted:{count}>")));
            }
        }
    }
    if let Some(presets) = redacted["Presets"].as_array() {
        redacted["Presets"] = json!(format!("<redacted:{}>", presets.len()));
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_diagnostics_scrubs_nested_settings_and_presets() {
        let mut s = config::defaults(std::path::Path::new(r"C:\MiniFolders"));
        s["WeatherCity"] = "Shanghai".into();
        s["EdgeExcludedApps"] = json!(["secret.exe"]);
        s["AppScenes"] = json!([{"Program": "game.exe", "Preset": "Work"}]);
        s["Todos"] = json!([{"Text": "私密待办"}]);
        s["Countdowns"] = json!([{"Title": "敏感日程"}]);
        s["DesktopPresets"] = json!([{"Name": "公司内部预设", "Values": {}}]);
        let out = redact_diagnostics(&s);
        let dumped = out.to_string();
        for leak in ["Shanghai", "secret.exe", "game.exe", "私密待办", "敏感日程", "公司内部预设"] {
            assert!(!dumped.contains(leak), "诊断报告泄漏了敏感信息: {leak}");
        }
        assert_eq!(out["Settings"]["WeatherCity"], "<redacted>");
        assert_eq!(out["Settings"]["Todos"], "<redacted:1>");
        assert_eq!(out["Presets"], "<redacted:1>");
    }
}
