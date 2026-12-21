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
    pub fn close_panel(&mut self) {
        if self.opened.take().is_none() {
            return;
        }
        unsafe {
            let _ = ShowWindow(self.panel, SW_HIDE);
            let _ = SetWindowDisplayAffinity(self.panel, WDA_NONE);
        }
        self.audio.show_mixer(false);
        self.music = None;
        self.file = None;
        self.animating = false;
        self.popup = None;
        self.outside = None;
        self.panel_target.update(vec![], false);
        self.pg = Default::default();
        if self.save_later {
            self.save()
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
            "more" => self.overflow.iter().map(Pill::title).collect(),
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
        if matches!(id, "settings" | "thispc") || id == "favorites" && !item.path.is_empty() {
            self.close_panel();
            return;
        }
        self.close_panel();
        let r = self.screen;
        let dpi = self.canvas.dpi;
        let (w, h) = match id {
            "recycle" | "folders" => (424., 480.),
            "clock" => (400., 504.),
            "music" | "volume" | "spectrum" => (400., 390.),
            "power" | "favorites" | "more" => {
                (282., 66. + self.choices(id).len().min(10) as f32 * 42.)
            }
            _ => (386., 350.),
        };
        let scale = dpi
            .min((r.bottom - r.top - self.canvas.dib.size.cy - 14) as f32 / h)
            .min((r.right - r.left - 12) as f32 / w);
        let width = (w * scale).round() as i32;
        let Ok(c) = Canvas::new(width, (h * scale).round() as i32, scale) else {
            return;
        };
        if matches!(id, "folders" | "recycle") {
            self.file = Some(files::Panel::new(self.panel, &item.path, &self.store.s))
        }
        if matches!(id, "volume" | "music" | "spectrum") {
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
        self.opened = Some(item);
        self.popup = Some(c);
        self.open_time = Instant::now();
        self.outside = None;
        self.draw_panel();
        unsafe {
            let _ = ShowWindow(self.panel, SW_SHOWNOACTIVATE);
        }
        self.schedule()
    }
    pub fn draw_panel(&mut self) {
        let Some(p) = &self.opened else { return };
        let choices = self.choices(p.id);
        let Some(c) = &mut self.popup else { return };
        let material = self.s.num("PillMaterial") >= 3;
        self.panel_time = Instant::now();
        if material {
            self.pg.sample(self.panel, self.point, c, &self.s, true);
        }
        c.start();
        let glass = if material {
            self.pg.paint(c, 0., 0., c.w, c.h, 19., &self.s)
        } else {
            None
        };
        let dark = glass.unwrap_or_else(|| os::dark(self.s.num("SettingsThemeMode")));
        c.theme(dark);
        c.tint(
            0.,
            0.,
            c.w,
            c.h,
            19.,
            c.bg,
            if glass.is_some() { 0.47 } else { 0.98 },
        );
        c.border(0.5, 0.5, c.w - 1., c.h - 1., 19., c.fg, 0.13, 1.);
        if let Some(panel) = &mut self.file {
            panel.draw(c);
            self.panel_target
                .update(panel.zones(), self.s.yes("CopyOnFolderDrop"));
            feedback(c, &self.panel_target);
        } else if let Some(panel) = &mut self.music {
            panel.draw(c, &self.audio, &self.audio.snapshot())
        } else if p.id == "clock" {
            self.clock.draw(c, &self.s)
        } else if choices.is_empty() {
            metrics::draw(
                c,
                p.id,
                &self.metrics,
                &self.metrics.snapshot(),
                self.s.str("MonitorGpuLuid"),
            )
        } else {
            c.text(&p.title(), 21., 9., 230., 38., 16., c.fg, true);
            let (x, y) = pos(self.panel, c.dpi);
            for (i, name) in choices.iter().take(10).enumerate() {
                let top = 50. + 42. * i as f32;
                let hover = x >= 10. && x <= c.w - 10. && y >= top && y < top + 39.;
                c.fill(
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
        let duration = self.s.num("AnimationDurationMs");
        let t = if duration > 0 {
            (self.open_time.elapsed().as_secs_f32() * 1000. / duration as f32).min(1.)
        } else {
            1.
        };
        self.animating = t < 1.;
        let remaining = (1. - t).powi(3);
        let mut point = self.point;
        point.y -= (9. * c.dpi * remaining) as i32;
        if let Err(e) = c
            .end()
            .and_then(|_| c.present(self.panel, point, (255. - remaining * 242.) as u8))
        {
            log(e)
        }
    }
    pub fn poll_panel(&mut self, now: Instant) {
        let p = os::cursor();
        let over = unsafe { WindowFromPoint(p) == self.bar };
        if !over && self.hover.take().is_some() {
            self.dirty = true
        }
        let Some(item) = self.opened.as_ref() else {
            return;
        };
        let stay = self.file.as_ref().is_some_and(files::Panel::pinned)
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
        let glass_changed = self.s.num("PillMaterial") >= 3
            && self
                .popup
                .as_ref()
                .is_some_and(|c| self.pg.sample(self.panel, self.point, c, &self.s, true));
        let period = match self.opened.as_ref().map(|v| v.id) {
            Some("spectrum") if self.audio.audible() => 35,
            Some("music" | "clock") => 115,
            Some("volume") => 250,
            Some("power" | "more" | "favorites" | "folders" | "recycle") => 60000,
            _ => 990,
        };
        if files_changed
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
        let i = if i == 9 && list.len() > 10 {
            os::menu(
                self.panel,
                &list.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            .wrapping_sub(1)
        } else {
            i
        };
        if i >= list.len() {
            return;
        }
        self.close_panel();
        match id {
            "power" if i == 5 => {
                if self.awake.is_some() {
                    os::awake(false);
                    self.awake = None
                } else {
                    let n = os::menu(self.bar, &["30 分钟", "1 小时", "直到取消"]);
                    if n > 0 && os::awake(true) {
                        self.awake = Some(
                            Instant::now() + Duration::from_secs([1800, 3600, 315360000][n - 1]),
                        )
                    }
                }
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
                if let Some(p) = self.overflow.get(i).cloned() {
                    self.activate(p)
                }
            }
            _ => {}
        }
    }
    pub fn panel_event(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> bool {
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
        let (x, y) = pos(self.panel, c.dpi);
        let before = (!matches!(msg, WM_MOUSEMOVE | files::WM_DRAG | WM_CAPTURECHANGED))
            .then(|| self.store.s.clone());
        let mut close = false;
        if let Some(f) = &mut self.file {
            close = f.event(msg, w, l, x, y, &mut self.store.s)
        } else if let Some(a) = &mut self.music {
            close = a.event(
                msg,
                w,
                l,
                x,
                y,
                &self.audio,
                &self.audio.snapshot(),
                &mut self.store.s,
            )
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
        if close || msg == WM_KEYDOWN && w.0 == 27 && self.file.is_none() {
            self.close_panel()
        } else if msg != WM_TIMER {
            self.draw_panel()
        }
        true
    }
    fn launch(&mut self, target: &str) {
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
    fn activate(&mut self, p: Pill) {
        match p.id {
            "settings" => self.show_settings(false),
            "thispc" => os::open(os::PC),
            "favorites" if !p.path.is_empty() => self.launch(&p.path),
            "volume" => self.audio.set_mute(!self.audio.snapshot().muted),
            "music" => self.audio.control(0),
            _ => self.show_panel(p),
        }
    }
    pub fn bar_event(&mut self, msg: u32, w: WPARAM) {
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
        self.hover = hit;
        if let Some(p) = hit.and_then(|i| self.pills.get(i)).cloned() {
            match msg {
                WM_MOUSEMOVE if changed => {
                    if !matches!(p.id, "settings" | "power" | "thispc" | "recycle") {
                        self.show_panel(p)
                    } else if self.opened.as_ref().is_some_and(|q| p.id != q.id) {
                        self.close_panel()
                    }
                }
                WM_LBUTTONUP => self.activate(p),
                WM_LBUTTONDBLCLK if matches!(p.id, "folders" | "recycle") => {
                    self.close_panel();
                    os::open(&p.path)
                }
                WM_RBUTTONUP if p.id == "recycle" => {
                    self.close_panel();
                    match os::menu(self.bar, &["打开回收站", "清空回收站…"]) {
                        1 => os::open(files::BIN),
                        2 => {
                            files::empty_bin(self.bar);
                        }
                        _ => {}
                    }
                }
                WM_RBUTTONUP if p.id == "thispc" => os::open("ms-settings:about"),
                WM_RBUTTONUP if p.id == "folders" => {
                    self.close_panel();
                    match os::menu(self.bar, &["打开文件夹", "设置为收件箱", "管理小文件夹"])
                    {
                        1 => os::open(&p.path),
                        2 => {
                            self.store.s["InboxFolder"] = p.path.into();
                            self.changed(true)
                        }
                        3 => {
                            self.show_settings(false);
                            self.action("page:3")
                        }
                        _ => {}
                    }
                }
                WM_RBUTTONUP => self.tray_menu(),
                WM_MOUSEWHEEL if p.id == "volume" => {
                    let step = (w.0 >> 16) as i16 as f32 / 120.;
                    if let Some(v) = self.audio.snapshot().volume {
                        self.audio.set_volume((v + step * 0.04).clamp(0., 1.))
                    }
                }
                _ => {}
            }
        }
        if changed || msg != WM_MOUSEMOVE {
            self.render_bar();
            self.schedule()
        }
    }
}
