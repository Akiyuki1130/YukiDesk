use super::*;
pub fn feedback(c: &Canvas, t: &files::DropTarget) {
    if let Some((r, label)) = t.active() {
        let l = r.left as f32 / c.dpi;
        let y = r.top as f32 / c.dpi;
        let w = (r.right - r.left) as f32 / c.dpi;
        let h = (r.bottom - r.top) as f32 / c.dpi;
        c.tint(l + 2., y + 2., w - 4., h - 4., 16., 0x462714, 0.86);
        c.center(&label, l + 2., y, w - 4., h, 12., 0xffd0b0, true);
    }
}
impl App {
    pub fn panel_open(&self) -> bool {
        self.opened.is_some() || self.quick.is_some()
    }
    pub fn step_panel_closing(&mut self, now: Instant) {
        if self.panel_open() {
            self.panel_closing = None;
            return;
        }
        let Some(motion) = self.panel_closing.as_mut() else {
            return;
        };
        let Some(c) = self.popup.as_ref() else {
            self.panel_closing = None;
            unsafe {
                let _ = ShowWindow(self.panel, SW_HIDE);
            }
            return;
        };
        let (mut pos, alpha, done) = motion.frame(now, c.dpi);
        // 面板退场采用轻微向上收起（相对于打开锚点上移 6 DIP）。
        let dy = pos.y - self.point.y;
        pos.y = self.point.y - dy;
        let _ = c.reposition(self.panel, pos, alpha);
        if done {
            self.panel_closing = None;
            unsafe {
                let _ = ShowWindow(self.panel, SW_HIDE);
            }
            if self.hidden || self.covered {
                self.popup = None;
                self.pg = Default::default();
            }
        }
    }
    pub fn close_panel_immediate(&mut self) {
        self.panel_closing = None;
        self.panel_morph = None;
        self.close_panel_inner(false);
    }
    pub fn close_panel(&mut self) {
        let animate = !self.store.isolated
            && self.quick.is_none()
            && self.s.num("AnimationDurationMs") > 0
            && self.popup.is_some()
            && unsafe { IsWindowVisible(self.panel).as_bool() };
        self.close_panel_inner(animate);
    }
    fn close_panel_inner(&mut self, animate_close: bool) {
        self.hover_since = None;
        self.flyout.hide();
        self.panel_morph = None;
        self.panel_choice_down = None;
        if !self.panel_open() {
            if !animate_close && self.panel_closing.take().is_some() {
                unsafe {
                    let _ = ShowWindow(self.panel, SW_HIDE);
                }
            }
            return;
        }
        self.opened = None;
        unsafe {
            self.quick = None;
            if GetCapture() == self.panel {
                let _ = ReleaseCapture();
            }
            if animate_close {
                let limit = self.s.num("AnimationDurationMs").min(110);
                let bounds = RECT {
                    left: self.point.x,
                    top: self.point.y,
                    ..Default::default()
                };
                self.panel_closing =
                    window_motion::WindowMotion::begin(None, bounds, true, limit);
                if self.panel_closing.is_none() {
                    let _ = ShowWindow(self.panel, SW_HIDE);
                }
            } else {
                self.panel_closing = None;
                let _ = ShowWindow(self.panel, SW_HIDE);
            }
        }
        self.audio.show_mixer(false);
        self.metrics.set_detailed(false);
        self.clock.on_close();
        self.opened_screen = None;
        self.music = None;
        self.file = None;
        self.shelf = None;
        self.clip_panel = None;
        self.animating = false;
        self.panel_dirty = false;
        self.panel_time = Instant::now();
        self.last_panel_sig = 0;
        self.outside = None;
        self.panel_target.update(vec![], false);
        self.backdrop_since = None;
        if !animate_close && (self.hidden || self.covered) {
            self.popup = None;
            self.pg = Default::default();
        }
        // 关闭面板瞬间立刻刷新顶栏胶囊指示态，避免激活横条延迟 1 秒才熄灭
        self.dirty = true;
        if !self.store.isolated {
            self.render_bar();
        }
    }
    pub(super) fn links(&self) -> Vec<(String, String)> {
        let mut out = vec![];
        for item in self.store.s.items("DesktopLinks") {
            let target = item.str("Target");
            if os::supported(target) {
                out.push((item.str("Title").to_owned(), target.to_owned()))
            }
        }
        if self.store.s.yes("TrackRecentDesktopTargets") {
            for item in self.store.s.items("RecentDesktopTargets") {
                if let Some(t) = item.as_str()
                    && os::supported(t)
                    && !out.iter().any(|(_, path)| path == t)
                {
                    out.push((
                        std::path::Path::new(t)
                            .file_name()
                            .and_then(|v| v.to_str())
                            .unwrap_or(t)
                            .into(),
                        t.into(),
                    ));
                }
            }
        }
        out
    }
    fn current_overflow(&self) -> &[Pill] {
        if self.panel_screen != self.screen
            && let Some(sb) = self
                .multi
                .bars
                .iter()
                .find(|b| b.screen == self.panel_screen)
        {
            return &sb.overflow;
        }
        &self.overflow
    }
    fn empty_folder_items(&self) -> &'static [(&'static str, &'static str, &'static str)] {
        const NORMAL: [(&str, &str, &str); 5] = [
            ("create_inbox", "\u{e8f4}", "新建默认「收件箱」"),
            ("new_folder", "\u{e710}", "新建小文件夹…"),
            ("connect", "\u{e71b}", "直连已有文件夹…"),
            ("open_root", "\u{e838}", "打开存储目录"),
            ("settings", "\u{e713}", "管理小文件夹设置…"),
        ];
        const MISSING: [(&str, &str, &str); 3] = [
            ("reset_root", "\u{e8f4}", "恢复默认目录并创建「收件箱」"),
            ("connect", "\u{e71b}", "直连已有文件夹…"),
            ("settings", "\u{e713}", "管理小文件夹设置…"),
        ];
        if self.empty_root_missing {
            &MISSING
        } else {
            &NORMAL
        }
    }
    pub(super) fn create_default_folder(&mut self, reset_root: bool) {
        if reset_root {
            self.store.s["StorageRoot"] = json!(self.store.root);
            self.store.s["Folders"] = json!([]);
        }
        let root = self.store.s.str("StorageRoot").to_owned();
        let target = std::path::Path::new(&root).join("收件箱");
        if let Err(err) = std::fs::create_dir_all(&target) {
            os::notice(self.bar, &format!("无法新建默认小文件夹「收件箱」\n{err}"));
            return;
        }
        if let Some(list) = self.store.s["Folders"].as_array_mut()
            && !list
                .iter()
                .any(|v| v.as_str().is_some_and(|n| n.eq_ignore_ascii_case("收件箱")))
        {
            list.push("收件箱".into());
        }
        self.store.s["ShowFolders"] = true.into();
        self.changed(true);
        // 同步刷新目录列表，让新建的「收件箱」胶囊零延迟出现在顶栏上。
        self.listing = None;
        self.folders = files::folders(&self.s);
        self.folders_loaded = true;
        self.preload_icons();
        self.dirty = true;
        self.multi.mark_all_dirty();
        self.draw_settings();
        self.render_bar();
    }
    pub(super) fn connect_folder_now(&mut self) {
        let Some(path) = os::select(HWND::default(), true, false)
            .and_then(|p| p.into_os_string().into_string().ok())
        else {
            return;
        };
        let same_dir = |a: &str, b: &str| {
            a.trim_end_matches(['\\', '/'])
                .eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
        };
        if self.folders.iter().any(|cur| same_dir(cur, &path)) {
            os::notice(self.bar, "顶栏已包含该文件夹。");
            return;
        }
        if let Some(links) = self.store.s["LinkedFolders"].as_array_mut()
            && !links
                .iter()
                .filter_map(Value::as_str)
                .any(|p| same_dir(p, &path))
        {
            links.push(path.into());
        }
        self.store.s["ShowFolders"] = true.into();
        self.changed(true);
        self.listing = None;
        self.folders = files::folders(&self.s);
        self.folders_loaded = true;
        self.preload_icons();
        self.dirty = true;
        self.multi.mark_all_dirty();
        self.draw_settings();
        self.render_bar();
    }
    fn choices(&self, id: &str) -> Vec<String> {
        match id {
            "power" => {
                let awake_label = if let Some(until) = self.awake {
                    let rem = until.saturating_duration_since(Instant::now()).as_secs();
                    if rem > 86400 * 30 {
                        "取消保持唤醒 · 直到取消".to_owned()
                    } else {
                        let mins = rem.div_ceil(60);
                        if mins >= 60 {
                            format!("取消保持唤醒 · 剩 {} 时 {} 分", mins / 60, mins % 60)
                        } else {
                            format!("取消保持唤醒 · 剩 {} 分钟", mins.max(1))
                        }
                    }
                } else {
                    "保持唤醒…".to_owned()
                };
                vec![
                    "关机".into(),
                    "重新启动".into(),
                    "睡眠".into(),
                    "锁定".into(),
                    "关闭显示器".into(),
                    awake_label,
                ]
            }
            "more" => self
                .current_overflow()
                .iter()
                .filter(|p| p.id != "spectrum")
                .map(Pill::title)
                .collect(),
            "favorites" => self
                .links()
                .into_iter()
                .map(|v| v.0)
                .chain(Some("管理常用项…".into()))
                .collect(),
            "folders" if self.file.is_none() => self
                .empty_folder_items()
                .iter()
                .map(|v| v.2.into())
                .collect(),
            _ => vec![],
        }
    }
    pub fn show_panel(&mut self, item: Pill) {
        if self
            .opened
            .as_ref()
            .is_some_and(|p| p.id == item.id && p.path == item.path)
        {
            return;
        }
        let id = item.id;
        if matches!(id, "settings" | "thispc" | "spectrum" | "plugin")
            || (id == "favorites" && !item.path.is_empty())
        {
            self.close_panel();
            return;
        }
        let empty_folders = id == "folders" && item.path.is_empty();
        // 灵动岛式跨面板形变：仅限同块显示器且合理距离内切换，避免跨多屏弹射飞窗。
        let morph_from = (self.opened.is_some()
            && self.opened_screen == Some(self.panel_screen)
            && self.quick.is_none()
            && !self.store.isolated
            && self.s.num("AnimationDurationMs") > 0)
            .then(|| {
                let sz = self.popup.as_ref().map_or(SIZE { cx: 360, cy: 360 }, |c| c.dib.size);
                (self.point.x, sz.cx, sz.cy)
            });
        let prev_morph = self.panel_morph.take();
        self.panel_closing = None;
        let next_detailed = matches!(
            id,
            "cpu" | "gpu" | "memory" | "network" | "performance" | "battery"
        );
        if morph_from.is_some() {
            // 仅清理内部面板状态而不隐藏窗口；在性能面板间切换时不抖动 detailed 开关，
            // 避免快速滑过 CPU/GPU 胶囊触发极短间隔重采导致 100% 尖峰或显示横杠。
            self.hover_since = None;
            self.flyout.hide();
            self.panel_choice_down = None;
            self.opened = None;
            self.audio.show_mixer(false);
            if !next_detailed {
                self.metrics.set_detailed(false);
            }
            self.clock.on_close();
            unsafe {
                if GetCapture() == self.panel {
                    let _ = ReleaseCapture();
                }
            }
            self.music = None;
            self.file = None;
            self.shelf = None;
            self.clip_panel = None;
            self.panel_target.update(vec![], false);
            self.backdrop_since = None;
            self.last_panel_sig = 0;
        } else {
            self.close_panel_immediate();
        }
        let r = self.panel_screen;
        let dpi = if r == self.screen {
            self.canvas.dpi
        } else {
            os::dpi_for_rect(r) * self.s.dec("Scale")
        };
        let bar_px = (bar::bar_height(&self.s) * dpi).round() as i32;
        if empty_folders {
            self.empty_root_missing = !std::path::Path::new(self.s.str("StorageRoot")).is_dir();
        }
        let file = (id == "recycle" || (id == "folders" && !item.path.is_empty()))
            .then(|| files::Panel::new(self.panel, &item.path, &self.store.s));
        let available = (r.bottom - r.top) as f32 / dpi;
        let (w, h) = match id {
            "recycle" | "folders" if file.is_some() => (
                file.as_ref().unwrap().width(),
                file.as_ref().unwrap().fitted_height(available),
            ),
            "folders" => (
                316.,
                86. + self.empty_folder_items().len() as f32 * 42.,
            ),
            "clock" => (400., 556.),
            "music" | "volume" => (400., 390.),
            "shelf" => (360., 380.),
            "clipboard" => (390., 420.),
            "power" | "favorites" | "more" => {
                (282., 66. + self.choices(id).len().min(10) as f32 * 42.)
            }
            _ => (386., 350.),
        };
        // 按完整视口确定缩放比例，图标加载和筛选时只改变画布尺寸。
        let max_h = if file.is_some() {
            files::Panel::height(&item.path, &self.store.s, available)
        } else {
            h
        };
        let scale = dpi
            .min((r.bottom - r.top - bar_px - 14).max(1) as f32 / max_h.max(1.))
            .min((r.right - r.left - 12).max(1) as f32 / w.max(1.))
            .max(0.25);
        let width = (w * scale).round().max(1.) as i32;
        let height = (h * scale).round().max(1.) as i32;
        let mut c = match self.popup.take() {
            Some(c)
                if c.dib.size
                    == (SIZE {
                        cx: width,
                        cy: height,
                    })
                    && c.dpi == scale =>
            {
                c
            }
            _ => match Canvas::new(width, height, scale) {
                Ok(c) => c,
                Err(e) => {
                    log(e);
                    return;
                }
            },
        };
        c.acrylic = true;
        apply_canvas_theme(&mut c, &self.s);
        self.pg.reopen();
        self.file = file;
        if id == "shelf" {
            self.shelf = Some(shelf::ShelfPanel::default());
        } else if id == "clipboard" {
            self.clip_panel = Some(clipboard::ClipboardPanel::default());
        }
        if matches!(id, "volume" | "music") {
            self.audio.show_mixer(id == "volume");
            self.music = Some(audio::Panel::new(id))
        }
        if matches!(id, "cpu" | "gpu" | "memory" | "network" | "performance" | "battery") {
            self.metrics.set_detailed(true);
        }
        let center = if item.x < 1. {
            (r.right - r.left) / 2
        } else {
            ((item.x + item.width * 0.5) * dpi) as i32
        };
        let max_x = (r.right - width - 5).max(r.left + 5);
        self.point = POINT {
            x: (r.left + center - width / 2).clamp(r.left + 5, max_x),
            y: r.top + bar_px + 3,
        };
        if let Some((from_x, from_w, from_h)) = morph_from
            && (from_x - self.point.x).abs() <= 900
        {
            let clamped_from_x = from_x.clamp(r.left + 5, max_x);
            self.panel_morph = window_motion::PanelMorph::begin(
                clamped_from_x,
                self.point.x,
                from_w,
                width,
                from_h,
                height,
                prev_morph.as_ref(),
                self.s.num("AnimationDurationMs"),
            );
        }
        self.pg.sample(self.panel, self.point, &c, &self.s, true);
        self.opened = Some(item);
        self.opened_screen = Some(self.panel_screen);
        self.popup = Some(c);
        self.open_time = Instant::now();
        self.outside = None;
        self.draw_panel();
        if self.opened.is_none() {
            return;
        }
        unsafe {
            if !self.store.isolated || IsWindowVisible(self.bar).as_bool() {
                if id == "clipboard" {
                    let _ = ShowWindow(self.panel, SW_SHOW);
                    let _ = SetForegroundWindow(self.panel);
                    let _ = SetFocus(Some(self.panel));
                } else {
                    let _ = ShowWindow(self.panel, SW_SHOWNOACTIVATE);
                }
            }
        }
        // 展开面板瞬间立刻重绘顶栏，让小胶囊的打开指示横条 0 延迟亮起
        self.dirty = true;
        if !self.store.isolated {
            self.render_bar();
        }
        self.schedule()
    }
    pub fn draw_panel(&mut self) {
        if !self.panel_open() {
            return;
        }
        let id = self.opened.as_ref().map_or("", |p| p.id);
        let choices = if self.file.is_some() {
            vec![]
        } else {
            self.choices(id)
        };
        let empty_items = (id == "folders" && self.file.is_none())
            .then(|| self.empty_folder_items());
        let Some(c) = &mut self.popup else { return };
        // 目录异步读完后再按可见行列更新画布，窗口始终贴住顶栏。
        if let Some(folder) = &self.file {
            let scr = self.panel_screen;
            let bar_dpi = if scr == self.screen {
                self.canvas.dpi
            } else {
                os::dpi_for_rect(scr) * self.s.dec("Scale")
            };
            let width = (folder.width() * c.dpi).round() as i32;
            let available = (scr.bottom - scr.top) as f32 / bar_dpi;
            let height = (folder.fitted_height(available) * c.dpi).round() as i32;
            if (width != c.dib.size.cx || height != c.dib.size.cy)
                && width <= scr.right - scr.left - 10
                && let Ok(mut next) = Canvas::new(width, height, c.dpi)
            {
                next.acrylic = true;
                apply_canvas_theme(&mut next, &self.s);
                let mid = self.point.x + c.dib.size.cx / 2;
                let max_x = (scr.right - width - 5).max(scr.left + 5);
                self.point.x = (mid - width / 2).clamp(scr.left + 5, max_x);
                *c = next;
                self.pg.reopen();
                self.backdrop_since = None;
                self.pg.sample(self.panel, self.point, c, &self.s, true);
            }
        }
        self.panel_dirty = false;
        self.panel_time = Instant::now();
        self.last_panel_sig = match id {
            "clock" => self.clock.panel_signature(),
            "music" => self.audio.media_revision().0,
            "volume" => self.audio.volume_revision(),
            _ => 0,
        };
        // 先提交完整的主题底色，再淡入模糊取景。取色变化不会反转文字和背景主题。
        let duration = self.s.num("AnimationDurationMs").clamp(0, 150);
        let fade = self.backdrop_since.map_or(0., |start| {
            if duration == 0 {
                1.
            } else {
                (start.elapsed().as_secs_f32() * 1000. / duration as f32).min(1.)
            }
        });
        self.pg.fade_in = fade;
        c.start();
        let glass = self.pg.paint(c, 0., 0., c.w, c.h, 19., &self.s).is_some();
        if glass {
            self.backdrop_since.get_or_insert(self.panel_time);
        }
        let liquid = self.s.num("PillMaterial") == 4;
        let overlay = if liquid {
            0.84 - 0.36 * fade
        } else {
            0.86 - 0.30 * fade
        };
        c.tint(0., 0., c.w, c.h, 19., c.bg, overlay);
        // 弹窗顶边精致 1px 内高光折光条 + 柔和轮廓边框
        c.fill_linear_gradient(
            18.,
            1.,
            (c.w - 36.).max(4.),
            1.2,
            0.6,
            (18., 1.),
            (c.w - 18., 1.),
            &[
                (0., 0xffffff, 0.),
                (0.35, 0xffffff, if c.dark { 0.22 } else { 0.55 }),
                (0.65, 0xffffff, if c.dark { 0.22 } else { 0.55 }),
                (1., 0xffffff, 0.),
            ],
        );
        c.border(0.5, 0.5, c.w - 1., c.h - 1., 19., c.fg, 0.13, 1.);
        if let Some(sheet) = &self.quick {
            sheet.draw(c);
        } else if let Some(panel) = &mut self.file {
            panel.draw(c);
            self.panel_target
                .update(panel.zones(), self.s.yes("CopyOnFolderDrop"));
            feedback(c, &self.panel_target);
        } else if let Some(shelf) = &mut self.shelf {
            if shelf.draw(c, &mut self.store.s) {
                self.save_later = true;
            }
            let zone = RECT {
                left: 0,
                top: 0,
                right: c.dib.size.cx,
                bottom: c.dib.size.cy,
            };
            self.panel_target
                .update(vec![(zone, files::SHELF_URI.into())], false);
            feedback(c, &self.panel_target);
        } else if let Some(clip_ui) = &mut self.clip_panel {
            clip_ui.draw(c, &self.clipboard);
        } else if let Some(panel) = &mut self.music {
            panel.draw(c, &self.audio, &self.audio.snapshot())
        } else if id == "clock" {
            self.clock.draw(c, &self.s)
        } else if choices.is_empty() {
            let pointer = pos(self.panel, c.dpi);
            metrics::draw(
                c,
                id,
                &self.metrics,
                &self.metrics.snapshot(),
                self.s.str("MonitorGpuLuid"),
                pointer,
            )
        } else if let Some(p) = &self.opened {
            let (x, y) = pos(self.panel, c.dpi);
            if let Some(items) = empty_items {
                c.text(&p.title(), 21., 11., c.w - 42., 30., 16., c.fg, true);
                let hint = if self.empty_root_missing {
                    "当前存储目录不存在，请恢复默认或直连目录"
                } else {
                    "存储目录下暂无子文件夹，可一键创建或直连"
                };
                c.text(hint, 21., 41., c.w - 42., 20., 12., c.sub, false);
                for (i, &(_, icon, name)) in items.iter().enumerate() {
                    let top = 70. + 42. * i as f32;
                    let hover = x >= 10. && x <= c.w - 10. && y >= top && y < top + 39.;
                    let primary = i == 0;
                    let (fill, alpha) = if hover {
                        (
                            draw::mix(c.card, c.accent, if primary { 0.30 } else { 0.19 }),
                            0.76,
                        )
                    } else if primary {
                        (draw::mix(c.card, c.accent, 0.14), 0.62)
                    } else {
                        (c.card, 0.44)
                    };
                    c.tint(13., top, c.w - 26., 38., 10., fill, alpha);
                    c.icon(
                        icon,
                        23.,
                        top,
                        20.,
                        38.,
                        15.,
                        if primary || hover { c.accent } else { c.sub },
                    );
                    c.text(
                        name,
                        49.,
                        top,
                        c.w - 86.,
                        38.,
                        13.5,
                        if primary { c.accent } else { c.fg },
                        primary,
                    );
                    c.icon("\u{e76c}", c.w - 40., top, 20., 38., 11., c.sub);
                }
            } else {
                c.text(&p.title(), 21., 9., 230., 38., 16., c.fg, true);
                for (i, name) in choices.iter().take(10).enumerate() {
                    let top = 50. + 42. * i as f32;
                    let hover = x >= 10. && x <= c.w - 10. && y >= top && y < top + 39.;
                    c.tint(
                        13.,
                        top,
                        c.w - 26.,
                        38.,
                        10.,
                        if hover {
                            draw::mix(c.card, c.accent, 0.19)
                        } else {
                            c.card
                        },
                        if hover { 0.72 } else { 0.44 },
                    );
                    let title = if i == 9 && choices.len() > 10 {
                        "全部项目…"
                    } else {
                        name
                    };
                    c.text(
                        title,
                        27.,
                        top,
                        c.w - 70.,
                        38.,
                        14.,
                        if p.id == "power" && i < 2 {
                            c.accent
                        } else {
                            c.fg
                        },
                        false,
                    );
                    c.icon("\u{e76c}", c.w - 44., top, 23., 38., 12., c.sub)
                }
            }
        }
        let (point, alpha, done) = if let Some(sheet) = &mut self.quick {
            sheet.motion.frame(Instant::now(), self.point, c.dpi)
        } else if let Some(morph) = &mut self.panel_morph {
            let (pt, a, d) = morph.frame(Instant::now(), self.point.y);
            if d {
                self.panel_morph = None;
            }
            (pt, a, d)
        } else {
            let duration = self.s.num("AnimationDurationMs");
            let t = if duration > 0 {
                (self.open_time.elapsed().as_secs_f32() * 1000. / duration as f32).min(1.)
            } else {
                1.
            };
            let remaining = (1. - t).powi(3);
            let mut point = self.point;
            point.y -= (9. * c.dpi * remaining) as i32;
            (point, (255. - remaining * 195.) as u8, t >= 1.)
        };
        self.animating = !done || (glass && fade < 1.);
        if let Err(e) = c.end().and_then(|_| c.present(self.panel, point, alpha)) {
            log(e);
            self.close_panel()
        } else if self.file.as_ref().is_some_and(files::Panel::menu_fresh) {
            self.sync_file_menu();
        }
    }
    pub fn poll_panel(&mut self, now: Instant) {
        if self.flyout.canvas.is_some() {
            // 个别窗口取不到前台鼠标捕获，点击菜单外区域时需兜底收起浮层菜单。
            let mouse_down = unsafe {
                (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
                    || (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0
            };
            if unsafe { GetCapture() != self.panel }
                && !os::contains(os::bounds(self.flyout.hwnd), os::cursor())
                && mouse_down
            {
                self.panel_event(WM_CANCELMODE, WPARAM(0), LPARAM(0));
                return;
            }
            // 底层面板可完成入场，但不把上方菜单再次采进亚克力背景。
            if self.animating || self.panel_dirty {
                self.draw_panel();
            }
            return;
        }
        if self.quick.is_some() {
            self.poll_quick();
            return;
        }
        let p = os::cursor();
        let under = unsafe { WindowFromPoint(p) };
        let over = under == self.bar;
        if !over {
            if self.hover.take().is_some() {
                self.hover_since = None;
                self.dirty = true;
            }
            if self.bar_pressed.take().is_some() {
                self.dirty = true;
            }
        }
        // 同步清理已离开副屏顶栏的悬停与按压态，并检查是否停留在打开该面板的副屏胶囊上。
        let mut over_secondary_opened = false;
        let mut secondary_cleared = false;
        for sb in &mut self.multi.bars {
            if under != sb.hwnd {
                if sb.hover.take().is_some() || sb.pressed.take().is_some() {
                    sb.dirty = true;
                    secondary_cleared = true;
                }
            } else if let Some(item) = self.opened.as_ref()
                && self.panel_screen == sb.screen
                && sb
                    .hover
                    .and_then(|i| sb.pills.get(i))
                    .is_some_and(|v| v.id == item.id && v.path == item.path)
            {
                over_secondary_opened = true;
            }
        }
        if secondary_cleared {
            self.render_bar();
        }
        if let Some((start, src_hwnd)) = self.hover_since
            && now.saturating_duration_since(start) >= ms(48)
        {
            self.hover_since = None;
            let bar_h = bar::bar_height(&self.s);
            if src_hwnd == self.bar {
                if let Some(pill) = self.hover.and_then(|idx| self.pills.get(idx)).cloned()
                    && pill.hit_in(
                        (p.x - self.screen.left) as f32 / self.canvas.dpi,
                        (p.y - self.screen.top) as f32 / self.canvas.dpi,
                        bar_h,
                    )
                {
                    self.panel_screen = self.screen;
                    self.show_panel(pill);
                }
            } else if let Some((scr, pill)) = self.multi.bars.iter().find_map(|sb| {
                if sb.hwnd != src_hwnd {
                    return None;
                }
                let pill = sb.hover.and_then(|idx| sb.pills.get(idx)).cloned()?;
                let hit = pill.hit_in(
                    (p.x - sb.screen.left) as f32 / sb.canvas.dpi,
                    (p.y - sb.screen.top) as f32 / sb.canvas.dpi,
                    bar_h,
                );
                hit.then_some((sb.screen, pill))
            }) {
                self.panel_screen = scr;
                self.show_panel(pill);
            }
        }
        let Some(item) = self.opened.as_ref() else {
            if self.popup.is_some() && now.saturating_duration_since(self.panel_time) > ms(3000) {
                self.popup = None;
                self.pg = Default::default();
                render_gpu::trim_offscreen();
            }
            return;
        };
        let stay = self.dragging_out
            || self.shelf.is_some()
            || self.clip_panel.is_some()
            || self.clock.dragging_volume()
            || self.file.as_ref().is_some_and(files::Panel::pinned)
            || self.music.as_ref().is_some_and(audio::Panel::dragging)
            || self.panel_target.active().is_some()
            || self.target.active().is_some()
            || self.multi.any_drop_active()
            || os::contains(os::bounds(self.panel), p)
            || over_secondary_opened
            || over
                && self.panel_screen == self.screen
                && self
                    .hover
                    .and_then(|i| self.pills.get(i))
                    .is_some_and(|v| v.id == item.id && v.path == item.path);
        if stay {
            self.outside = None
        } else if now.duration_since(*self.outside.get_or_insert(now))
            > ms(self.s.num("HoverCloseDelayMs") as u64)
        {
            self.close_panel();
            return;
        }
        // 空闲轮询时不复制整份配置，只有收到新目录快照或图标才重绘。
        let arrivals = self.file.as_ref().map(|f| f.revision());
        let files_changed = self
            .file
            .as_mut()
            .is_some_and(|f| f.refresh(&mut self.store.s));
        if files_changed
            && self.file.as_ref().map(|f| f.revision()) != arrivals
            && !self.s.str("InboxFolder").is_empty()
        {
            self.save_later = true;
        }
        // 滚动期间复用已合成的背景。每帧只移动文件区域，悬停跟随当前帧。
        let scrolling = self.file.as_ref().is_some_and(files::Panel::scrolling);
        let moved = if scrolling && let (Some(folder), Some(c)) = (&mut self.file, &self.popup) {
            let (x, y) = pos(self.panel, c.dpi);
            folder.advance_scroll(now, x, y)
        } else {
            false
        };
        let glass_changed = !scrolling
            && self
                .popup
                .as_ref()
                .is_some_and(|c| self.pg.sample(self.panel, self.point, c, &self.s, true));
        let (period, panel_changed) = match self.opened.as_ref().map(|v| v.id) {
            Some("clock") => {
                let anim = self.clock.animating();
                (
                    if anim { 16 } else { 60000 },
                    anim || self.clock.panel_signature() != self.last_panel_sig,
                )
            }
            Some("music") => {
                let (rev, playing) = self.audio.media_revision();
                let animating = self.music.as_ref().is_some_and(audio::Panel::animating);
                (
                    if animating {
                        33
                    } else if playing {
                        500
                    } else {
                        60000
                    },
                    rev != self.last_panel_sig,
                )
            }
            Some("volume") => (
                60000,
                self.audio.volume_revision() != self.last_panel_sig,
            ),
            Some("power" | "more" | "favorites" | "folders" | "recycle" | "shelf" | "clipboard") => (60000, false),
            _ => (990, false),
        };
        if files_changed
            || moved
            || panel_changed
            || self.panel_dirty
            || self.animating
            || glass_changed
            || now.saturating_duration_since(self.panel_time) >= ms(period)
        {
            self.draw_panel()
        }
    }
    fn choose_panel(&mut self, id: &str, i: usize) {
        let list = self.choices(id);
        if i >= list.len() {
            return;
        }
        if i == 9 && list.len() > 10 {
            let sheet = if id == "favorites" {
                quick::Sheet::favorites(self.links())
            } else {
                quick::Sheet::more(self.current_overflow())
            };
            self.show_quick(sheet, self.opened.clone());
            return;
        }
        if id == "power" && i == 5 && self.awake.is_none() {
            self.show_quick(quick::Sheet::awake(), self.opened.clone());
            return;
        }
        // 立即关闭 TOPMOST 面板再触发确认框/文件选择器，避免退场动画期遮挡模态对话框。
        self.close_panel_immediate();
        match id {
            "power" if i == 5 => {
                os::awake(false);
                self.awake = None;
            }
            "power" => os::power(self.bar, i),
            "favorites" => {
                if let Some((_, target)) = self.links().get(i) {
                    self.launch(target)
                } else {
                    self.show_settings(false);
                    self.action("page:4")
                }
            }
            "folders" => {
                let Some(&(act, _, _)) = self.empty_folder_items().get(i) else {
                    return;
                };
                match act {
                    "create_inbox" => self.create_default_folder(false),
                    "reset_root" => self.create_default_folder(true),
                    "new_folder" => {
                        self.show_settings(false);
                        self.action("page:3");
                        self.action("manage:new");
                    }
                    "connect" => self.connect_folder_now(),
                    "open_root" => {
                        let root = self.s.str("StorageRoot").to_owned();
                        if !root.is_empty() {
                            let _ = self.open_target(root, false);
                        }
                    }
                    "settings" => {
                        self.show_settings(false);
                        self.action("page:3");
                    }
                    _ => {}
                }
            }
            "more" => {
                if let Some(p) = self
                    .current_overflow()
                    .iter()
                    .filter(|p| p.id != "spectrum")
                    .nth(i)
                    .cloned()
                {
                    self.activate(p)
                }
            }
            _ => {}
        }
    }
    pub fn panel_event(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        if self.quick.is_some() {
            return self.quick_event(msg, w);
        }
        let msg = if self.file.is_some()
            && msg == WM_SYSKEYDOWN
            && w.0 == VK_UP.0 as usize
            && (l.0 & (1 << 29)) != 0
        {
            WM_KEYDOWN
        } else {
            msg
        };
        if !matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_MOUSEMOVE
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONUP
                | WM_XBUTTONUP
                | WM_MOUSEWHEEL
                | WM_CHAR
                | WM_IME_STARTCOMPOSITION
                | WM_IME_ENDCOMPOSITION
                | WM_IME_CHAR
                | WM_KEYDOWN
                | WM_KILLFOCUS
                | WM_TIMER
                | WM_CANCELMODE
                | WM_CAPTURECHANGED
                | files::WM_DRAG
                | files::WM_CHANGED
        ) {
            return false;
        }
        let Some(item) = self.opened.as_ref() else {
            return false;
        };
        let id = item.id;
        let Some(c) = &self.popup else { return false };
        if self.flyout.canvas.is_some() && !matches!(msg, files::WM_CHANGED | WM_TIMER) {
            self.file_menu_event(msg, w, os::cursor());
            return true;
        }
        let (x, y) = pos(self.panel, c.dpi);
        if msg == WM_MOUSEMOVE && self.file.as_ref().is_some_and(|f| !f.needs_motion(x, y)) {
            return true;
        }
        // IME 组合启停消息仅记录状态并放行给 DefWindowProcW，防止截断中文输入法候选窗链路。
        if matches!(msg, WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION) {
            if let Some(f) = &mut self.file {
                f.event(msg, w, l, 0., 0., &mut self.store.s);
            }
            return false;
        }
        let before = (!matches!(
            msg,
            WM_MOUSEMOVE | files::WM_DRAG | WM_CAPTURECHANGED
        ) && (msg != WM_MOUSEWHEEL || id == "clock"))
            .then(|| self.store.s.clone());
        let mut close = false;
        if let Some(f) = &mut self.file {
            if msg == files::WM_CHANGED
                && let Some((path, names)) = self.panel_target.take_dropped()
                && self.s.str("InboxFolder").eq_ignore_ascii_case(&path)
            {
                files::record_arrivals(&mut self.store.s, &path, &names);
                self.save_later = true;
            }
            close = f.event(msg, w, l, x, y, &mut self.store.s)
        } else if let Some(sh) = &mut self.shelf {
            if msg == files::WM_CHANGED
                && let Some((uri, paths)) = self.panel_target.take_dropped()
                && uri == files::SHELF_URI
            {
                shelf::ShelfPanel::add_paths(&mut self.store.s, &paths);
                sh.sync(&mut self.store.s);
                self.save_later = true;
            } else {
                let cw = c.w;
                close = sh.event(msg, w, x, y, cw, &mut self.store.s);
                let open_req = sh.open_request.take();
                let copy_req = sh.copy_all_request.take();
                if let Some(paths) = copy_req {
                    let ok = clipboard::copy_files_hdrop(self.bar, &paths);
                    sh.set_copy_result(ok);
                }
                if let Some(open_p) = open_req {
                    let _ = self.open_target(open_p, true);
                }
            }
        } else if let Some(clip_ui) = &mut self.clip_panel {
            if msg == WM_KILLFOCUS && self.open_time.elapsed() >= ms(80) {
                close = true;
            } else {
                let cw = c.w;
                close = clip_ui.event(msg, w, x, y, cw, &mut self.clipboard);
                if clip_ui.pasted_id.take().is_some() {
                    // 必须立即隐藏面板并归还焦点至原前台窗口，再触发 Ctrl+V，彻底解决 110ms 动画竞态失败。
                    let target_hwnd = self.prev_foreground;
                    self.close_panel_immediate();
                    unsafe {
                        if !target_hwnd.is_invalid() && IsWindow(Some(target_hwnd)).as_bool() {
                            let _ = SetForegroundWindow(target_hwnd);
                        }
                    }
                    clipboard::simulate_ctrl_v(target_hwnd);
                    return true;
                }
            }
        } else if let Some(a) = &mut self.music {
            if msg == WM_MOUSEMOVE && !a.needs_motion(x, y) {
                return true;
            }
            let dragging = a.dragging();
            close = a.event(
                msg,
                w,
                l,
                x,
                y,
                &self.audio,
                &self.audio.snapshot(),
                &mut self.store.s,
            );
            unsafe {
                if !dragging && a.dragging() && IsWindowVisible(self.panel).as_bool() {
                    let _ = SetForegroundWindow(self.panel);
                    let _ = SetCapture(self.panel);
                } else if dragging && !a.dragging() && GetCapture() == self.panel {
                    let _ = ReleaseCapture();
                }
            }
        } else if id == "clock" {
            let dragging = self.clock.dragging_volume();
            close = self.clock.event(msg, w, l, x, y, &mut self.store.s);
            unsafe {
                if !dragging && self.clock.dragging_volume() && IsWindowVisible(self.panel).as_bool()
                {
                    let _ = SetForegroundWindow(self.panel);
                    let _ = SetCapture(self.panel);
                } else if dragging
                    && !self.clock.dragging_volume()
                    && GetCapture() == self.panel
                {
                    let _ = ReleaseCapture();
                }
            }
        } else if matches!(msg, WM_LBUTTONDOWN | WM_CANCELMODE | WM_CAPTURECHANGED) {
            if msg == WM_LBUTTONDOWN
                && (matches!(id, "more" | "favorites" | "power")
                    || (id == "folders" && self.file.is_none()))
            {
                let list_top = if id == "folders" { 70. } else { 50. };
                if y >= list_top {
                    let idx = ((y - list_top) / 42.) as usize;
                    self.panel_choice_down =
                        ((y - list_top) - idx as f32 * 42. < 39.).then_some(idx);
                } else {
                    self.panel_choice_down = None;
                }
            } else {
                self.panel_choice_down = None;
            }
        } else if msg == WM_LBUTTONUP {
            let down_choice = self.panel_choice_down.take();
            if id == "battery" && (248. ..278.).contains(&y) && (20. ..366.).contains(&x) {
                let offset = x - 20.;
                let idx = (offset / 118.) as usize;
                if idx < 3 && offset % 118. < 110. {
                    let bar_raw = self.bar.0 as isize;
                    let icon_raw = self.icon.0 as isize;
                    let metrics_wake = self.metrics.clone_wake();
                    let _ = std::thread::Builder::new()
                        .name("YukiDesk PowerPlan".into())
                        .spawn(move || {
                            let ok = os::set_power_scheme(idx);
                            let label = ["节能模式", "平衡模式", "高性能模式"][idx];
                            if ok {
                                let _ = metrics_wake.try_send(());
                            }
                            os::toast_notify_async(
                                HWND(bar_raw as _),
                                HICON(icon_raw as _),
                                "YukiDesk 电源计划",
                                if ok {
                                    format!("已切换至 Windows {label}")
                                } else {
                                    format!("系统未启用 {label} 电源方案")
                                },
                            );
                        });
                    close = true
                }
            } else if id == "battery" && y > 286. && y < 328. {
                let _ = self.open_target("ms-settings:powersleep".into(), false);
                close = true
            } else if matches!(id, "cpu" | "gpu" | "memory" | "performance")
                && (20. ..366.).contains(&x)
                && (304. ..338.).contains(&y)
            {
                let _ = self.open_target("taskmgr.exe".into(), false);
                close = true
            } else if id == "network"
                && (20. ..366.).contains(&x)
                && (304. ..338.).contains(&y)
            {
                let _ = self.open_target("ms-settings:network".into(), false);
                close = true
            } else if matches!(id, "more" | "favorites" | "power")
                || (id == "folders" && self.file.is_none())
            {
                let list_top = if id == "folders" { 70. } else { 50. };
                if y >= list_top {
                    let idx = ((y - list_top) / 42.) as usize;
                    if (y - list_top) - idx as f32 * 42. < 39. && down_choice == Some(idx) {
                        self.choose_panel(id, idx);
                        return true;
                    }
                }
            }
        }
        self.after_panel_event(
            before,
            close
                || msg == WM_KEYDOWN
                    && w.0 == VK_ESCAPE.0 as usize
                    && self.file.is_none()
                    && self.music.is_none()
                    && id != "clock",
            msg,
        )
    }
    pub(super) fn after_panel_event(
        &mut self,
        before: Option<Value>,
        mut close: bool,
        msg: u32,
    ) -> bool {
        if let Some((path, remember)) = self.file.as_mut().and_then(files::Panel::take_open)
            && !self.open_target(path, remember)
        {
            close = false;
        }
        if let Some(ql_path) = self.file.as_mut().and_then(files::Panel::take_quicklook) {
            self.quicklook.open(&ql_path, &self.s);
        }
        if let Some(f) = &mut self.file {
            let to_shelf = f.take_shelf_add();
            if !to_shelf.is_empty() {
                shelf::ShelfPanel::add_paths(&mut self.store.s, &to_shelf);
                self.save_later = true;
            }
        }
        if before.is_some_and(|b| b != self.store.s) {
            self.save_later = true;
            for k in [
                "PreferredMediaSource",
                "DesktopLinks",
                "RecentDesktopTargets",
                "ShowFavorites",
                "FocusToday",
                "AmbientVolume",
                "DropShelfItems",
            ] {
                self.s[k] = self.store.s[k].clone()
            }
            self.dirty = true;
            if self.music.is_some() {
                self.configure()
            }
        }
        if close {
            self.close_panel()
        } else if msg == WM_MOUSEMOVE || msg == WM_MOUSEWHEEL || msg == files::WM_DRAG {
            self.panel_dirty = true;
            self.schedule()
        } else if msg != WM_TIMER {
            self.draw_panel()
        }
        true
    }
    pub(super) fn launch(&mut self, target: &str) {
        if os::supported(target) {
            self.open_target(target.to_owned(), true);
        }
    }
    pub(super) fn activate(&mut self, p: Pill) {
        match p.id {
            "settings" => self.show_settings(false),
            "thispc" => {
                let _ = self.open_target(os::PC.into(), false);
            }
            "favorites" if !p.path.is_empty() => self.launch(&p.path),
            "plugin" => {
                if !p.path.is_empty() && os::supported(&p.path) {
                    let _ = self.open_target(p.path, false);
                } else {
                    os::copy_text(self.bar, &p.name);
                }
            }
            "volume" => self.audio.set_mute(!self.audio.snapshot().muted),
            "music" if self.audio.bar_snapshot().has_session => self.audio.control(0),
            _ => self.show_panel(p),
        }
    }
    pub fn bar_event(&mut self, msg: u32, w: WPARAM) {
        if self.quick.is_some() && matches!(msg, WM_MOUSEMOVE | WM_MOUSEWHEEL) {
            return;
        }
        let (x, y) = pos(self.bar, self.canvas.dpi);
        let hit = self
            .pills
            .iter()
            .position(|v| v.hit_in(x, y, bar::bar_height(&self.s)));
        if msg == files::WM_CHANGED {
            if let Some((path, names)) = self.target.take_dropped()
                && self.s.str("InboxFolder").eq_ignore_ascii_case(&path)
            {
                files::record_arrivals(&mut self.store.s, &path, &names);
                self.save_later = true;
            }
            self.list();
            if let Some(f) = &mut self.file {
                f.event(msg, w, LPARAM(0), x, y, &mut self.store.s);
            }
            self.render_bar();
            return;
        }
        if self.covered {
            self.covered = false;
            self.covered_since = None;
            self.configure()
        }
        let changed = self.hover != hit;
        if changed {
            self.hover_since = None;
            if self.bar_pressed.is_some() && self.bar_pressed != hit {
                self.bar_pressed = None;
            }
        }
        self.hover = hit;
        if msg == WM_LBUTTONDOWN {
            self.suppress_bar_up = false;
            self.bar_pressed = hit;
            self.render_bar();
            return;
        }
        if msg == WM_LBUTTONUP {
            self.bar_pressed = None;
            if std::mem::take(&mut self.suppress_bar_up) {
                self.render_bar();
                return;
            }
        }
            if msg == files::WM_DRAG {
                self.dirty = true;
            }
            if let Some(p) = hit.and_then(|i| self.pills.get(i)).cloned() {
            match msg {
                WM_MOUSEMOVE if changed => {
                    if !matches!(
                        p.id,
                        "settings" | "power" | "thispc" | "recycle" | "spectrum" | "plugin"
                    ) {
                        self.hover_since = Some((Instant::now(), self.bar))
                    } else if self.opened.as_ref().is_some_and(|q| p.id != q.id) {
                        self.close_panel()
                    }
                }
                WM_RBUTTONUP => {
                    self.panel_screen = self.screen;
                    self.show_quick(quick::Sheet::for_pill(&p, self.hidden), Some(p))
                }
                _ if p.id == "spectrum" => {}
                WM_LBUTTONUP => {
                    self.hover_since = None;
                    self.panel_screen = self.screen;
                    self.activate(p)
                }
                WM_LBUTTONDBLCLK if matches!(p.id, "folders" | "recycle") && !p.path.is_empty() => {
                    self.suppress_bar_up = true;
                    if self.open_target(p.path, false) {
                        self.close_panel();
                    }
                }
                WM_MOUSEWHEEL if p.id == "volume" => self.audio.wheel_volume((w.0 >> 16) as i16),
                _ => {}
            }
        } else if msg == WM_RBUTTONUP {
            self.tray_menu();
        }
        if changed || msg != WM_MOUSEMOVE {
            self.render_bar();
            self.schedule()
        }
    }
}
