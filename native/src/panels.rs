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
    pub fn close_panel(&mut self) {
        self.hover_since = None;
        self.flyout.hide();
        if !self.panel_open() {
            return;
        }
        self.opened = None;
        unsafe {
            self.quick = None;
            if GetCapture() == self.panel {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(self.panel, SW_HIDE);
        }
        self.audio.show_mixer(false);
        self.music = None;
        self.file = None;
        self.animating = false;
        self.panel_dirty = false;
        self.panel_time = Instant::now();
        self.outside = None;
        self.panel_target.update(vec![], false);
        self.backdrop_since = None;
        if self.hidden || self.covered {
            self.popup = None;
            self.pg = Default::default();
        }
    }
    fn links(&self) -> Vec<(String, String)> {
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
    fn choices(&self, id: &str) -> Vec<String> {
        match id {
            "power" => vec![
                "关机",
                "重新启动",
                "睡眠",
                "锁定",
                "关闭显示器",
                if self.awake.is_some() {
                    "取消保持唤醒"
                } else {
                    "保持唤醒…"
                },
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            "more" => self
                .overflow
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
        if matches!(id, "settings" | "thispc" | "spectrum")
            || id == "favorites" && !item.path.is_empty()
        {
            self.close_panel();
            return;
        }
        self.close_panel();
        let r = self.screen;
        let dpi = self.canvas.dpi;
        let file = matches!(id, "folders" | "recycle")
            .then(|| files::Panel::new(self.panel, &item.path, &self.store.s));
        let available = (r.bottom - r.top) as f32 / dpi;
        let (w, h) = match id {
            "recycle" | "folders" => (
                file.as_ref().unwrap().width(),
                file.as_ref().unwrap().fitted_height(available),
            ),
            "clock" => (400., 504.),
            "music" | "volume" => (400., 390.),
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
            .min((r.bottom - r.top - self.canvas.dib.size.cy - 14) as f32 / max_h)
            .min((r.right - r.left - 12) as f32 / w);
        let width = (w * scale).round() as i32;
        let height = (h * scale).round() as i32;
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
        c.theme(os::dark(self.s.num("SettingsThemeMode")));
        self.pg.reopen();
        self.file = file;
        if matches!(id, "volume" | "music") {
            self.audio.show_mixer(id == "volume");
            self.music = Some(audio::Panel::new(id))
        }
        let center = if item.x < 1. {
            (r.right - r.left) / 2
        } else {
            ((item.x + item.width * 0.5) * dpi) as i32
        };
        self.point = POINT {
            x: (r.left + center - width / 2).clamp(r.left + 5, r.right - width - 5),
            y: r.top + self.canvas.dib.size.cy + 3,
        };
        self.pg.sample(self.panel, self.point, &c, &self.s, true);
        self.opened = Some(item);
        self.popup = Some(c);
        self.open_time = Instant::now();
        self.outside = None;
        self.draw_panel();
        if self.opened.is_none() {
            return;
        }
        unsafe {
            if !self.store.isolated || IsWindowVisible(self.bar).as_bool() {
                let _ = ShowWindow(self.panel, SW_SHOWNOACTIVATE);
            }
        }
        self.schedule()
    }
    pub fn draw_panel(&mut self) {
        if !self.panel_open() {
            return;
        }
        let id = self.opened.as_ref().map_or("", |p| p.id);
        let choices = self.choices(id);
        let Some(c) = &mut self.popup else { return };
        // 目录异步读完后再按可见行列更新画布，窗口始终贴住顶栏。
        if let Some(folder) = &self.file {
            let width = (folder.width() * c.dpi).round() as i32;
            let available = (self.screen.bottom - self.screen.top) as f32 / self.canvas.dpi;
            let height = (folder.fitted_height(available) * c.dpi).round() as i32;
            if (width != c.dib.size.cx || height != c.dib.size.cy)
                && width <= self.screen.right - self.screen.left - 10
                && let Ok(mut next) = Canvas::new(width, height, c.dpi)
            {
                next.acrylic = true;
                next.theme(os::dark(self.s.num("SettingsThemeMode")));
                let mid = self.point.x + c.dib.size.cx / 2;
                self.point.x =
                    (mid - width / 2).clamp(self.screen.left + 5, self.screen.right - width - 5);
                *c = next;
                self.pg.reopen();
                self.backdrop_since = None;
                self.pg.sample(self.panel, self.point, c, &self.s, true);
            }
        }
        self.panel_dirty = false;
        self.panel_time = Instant::now();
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
        c.tint(0., 0., c.w, c.h, 19., c.bg, 0.86 - 0.30 * fade);
        c.border(0.5, 0.5, c.w - 1., c.h - 1., 19., c.fg, 0.13, 1.);
        if let Some(sheet) = &self.quick {
            sheet.draw(c);
        } else if let Some(panel) = &mut self.file {
            panel.draw(c);
            self.panel_target
                .update(panel.zones(), self.s.yes("CopyOnFolderDrop"));
            feedback(c, &self.panel_target);
        } else if let Some(panel) = &mut self.music {
            panel.draw(c, &self.audio, &self.audio.snapshot())
        } else if id == "clock" {
            self.clock.draw(c, &self.s)
        } else if choices.is_empty() {
            metrics::draw(
                c,
                id,
                &self.metrics,
                &self.metrics.snapshot(),
                self.s.str("MonitorGpuLuid"),
            )
        } else if let Some(p) = &self.opened {
            c.text(&p.title(), 21., 9., 230., 38., 16., c.fg, true);
            let (x, y) = pos(self.panel, c.dpi);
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
        let (point, alpha, done) = if let Some(sheet) = &mut self.quick {
            sheet.motion.frame(Instant::now(), self.point, c.dpi)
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
        let over = unsafe { WindowFromPoint(p) == self.bar };
        if !over && self.hover.take().is_some() {
            self.hover_since = None;
            self.dirty = true
        }
        if let Some(start) = self.hover_since
            && now.saturating_duration_since(start) >= ms(48)
        {
            self.hover_since = None;
            if let Some(pill) = self.hover.and_then(|idx| self.pills.get(idx)).cloned()
                && pill.hit(
                    (p.x - self.screen.left) as f32 / self.canvas.dpi,
                    (p.y - self.screen.top) as f32 / self.canvas.dpi,
                )
            {
                self.show_panel(pill);
            }
        }
        let Some(item) = self.opened.as_ref() else {
            if self.popup.is_some() && now.saturating_duration_since(self.panel_time) > ms(3000) {
                self.popup = None;
                self.pg = Default::default();
            }
            return;
        };
        let stay = self.file.as_ref().is_some_and(files::Panel::pinned)
            || self.music.as_ref().is_some_and(audio::Panel::dragging)
            || self.panel_target.active().is_some()
            || self.target.active().is_some()
            || os::contains(os::bounds(self.panel), p)
            || over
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
        let period = match self.opened.as_ref().map(|v| v.id) {
            Some("music" | "clock") => 115,
            Some("volume") => 250,
            Some("power" | "more" | "favorites" | "folders" | "recycle") => 60000,
            _ => 990,
        };
        if files_changed
            || moved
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
                quick::Sheet::more(&self.overflow)
            };
            self.show_quick(sheet, self.opened.clone());
            return;
        }
        if id == "power" && i == 5 && self.awake.is_none() {
            self.show_quick(quick::Sheet::awake(), self.opened.clone());
            return;
        }
        self.close_panel();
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
            "more" => {
                if let Some(p) = self
                    .overflow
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
                | WM_MOUSEWHEEL
                | WM_CHAR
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
        let before = (!matches!(
            msg,
            WM_MOUSEMOVE | files::WM_DRAG | WM_CAPTURECHANGED | WM_MOUSEWHEEL
        ))
        .then(|| self.store.s.clone());
        let mut close = false;
        if let Some(f) = &mut self.file {
            close = f.event(msg, w, l, x, y, &mut self.store.s)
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
            close = self.clock.event(msg, w, l, x, y, &mut self.store.s)
        } else if msg == WM_LBUTTONUP {
            if id == "battery" && y > 286. && y < 328. {
                os::open("ms-settings:powersleep");
                close = true
            } else if matches!(id, "more" | "favorites" | "power") && y >= 50. {
                self.choose_panel(id, ((y - 50.) / 42.) as usize);
                return true;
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
        close: bool,
        msg: u32,
    ) -> bool {
        if before.is_some_and(|b| b != self.store.s) {
            self.save_later = true;
            for k in [
                "PreferredMediaSource",
                "DesktopLinks",
                "RecentDesktopTargets",
                "ShowFavorites",
                "FocusToday",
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
        if !os::supported(target) {
            return;
        }
        os::open(target);
        if self.s.yes("TrackRecentDesktopTargets") {
            let mut recent = vec![json!(target)];
            recent.extend(
                self.s
                    .items("RecentDesktopTargets")
                    .iter()
                    .filter(|v| v.as_str() != Some(target))
                    .take(19)
                    .cloned(),
            );
            self.s["RecentDesktopTargets"] = Value::Array(recent);
            self.store.s["RecentDesktopTargets"] = self.s["RecentDesktopTargets"].clone();
            self.save_later = true
        }
    }
    pub(super) fn activate(&mut self, p: Pill) {
        match p.id {
            "settings" => self.show_settings(false),
            "thispc" => os::open(os::PC),
            "favorites" if !p.path.is_empty() => self.launch(&p.path),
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
        let hit = self.pills.iter().position(|v| v.hit(x, y));
        if msg == files::WM_CHANGED {
            self.list();
            if let Some(f) = &mut self.file {
                f.event(msg, w, LPARAM(0), x, y, &mut self.store.s);
            }
            self.render_bar();
            return;
        }
        if self.covered {
            self.covered = false;
            self.configure()
        }
        let changed = self.hover != hit;
        if changed {
            self.hover_since = None;
        }
        self.hover = hit;
        if let Some(p) = hit.and_then(|i| self.pills.get(i)).cloned() {
            match msg {
                WM_MOUSEMOVE if changed => {
                    if !matches!(
                        p.id,
                        "settings" | "power" | "thispc" | "recycle" | "spectrum"
                    ) {
                        self.hover_since = Some(Instant::now())
                    } else if self.opened.as_ref().is_some_and(|q| p.id != q.id) {
                        self.close_panel()
                    }
                }
                WM_RBUTTONUP => self.show_quick(quick::Sheet::for_pill(&p, self.hidden), Some(p)),
                _ if p.id == "spectrum" => {}
                WM_LBUTTONUP => {
                    self.hover_since = None;
                    self.activate(p)
                }
                WM_LBUTTONDBLCLK if matches!(p.id, "folders" | "recycle") => {
                    self.close_panel();
                    os::open(&p.path)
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
