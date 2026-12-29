//! 顶栏与文件操作卡片共用的过渡。动画只改变窗口的位置、整体透明度。
use super::*;

pub(super) struct Motion {
    started: Option<Instant>,
    duration: Duration,
    above: bool,
    from: f32,
    visible: f32,
    closing: bool,
}

impl Default for Motion {
    fn default() -> Self {
        Self::new(0, false)
    }
}

impl Motion {
    pub(super) fn new(millis: i32, above: bool) -> Self {
        let from = if millis > 0 { 0.16 } else { 1. };
        Self {
            started: None,
            duration: ms(millis.clamp(0, 145) as u64),
            above,
            from,
            visible: from,
            closing: false,
        }
    }

    pub(super) fn closing(&self) -> bool {
        self.closing
    }

    pub(super) fn close(&mut self, millis: i32) -> bool {
        if !self.closing {
            // 快速开关时从屏幕上的最后一帧折返。
            self.from = self.visible;
            self.started = None;
            self.duration = ms(millis.clamp(0, 105) as u64).mul_f32(self.from.sqrt());
            self.closing = true;
        }
        !self.duration.is_zero()
    }

    pub(super) fn frame(&mut self, now: Instant, mut point: POINT, dpi: f32) -> (POINT, u8, bool) {
        let start = *self.started.get_or_insert(now);
        let t = if self.duration.is_zero() {
            1.
        } else {
            (now.saturating_duration_since(start).as_secs_f32() / self.duration.as_secs_f32())
                .min(1.)
        };
        self.visible = if self.closing {
            self.from * (1. - t * t * (3. - 2. * t))
        } else {
            1. - (1. - self.from) * (1. - t).powi(3)
        };
        let offset = (4. * dpi * (1. - self.visible)).round() as i32;
        point.y += if self.above { offset } else { -offset };
        (point, (255. * self.visible).round() as u8, t >= 1.)
    }
}

pub(super) struct Layer {
    pub hwnd: HWND,
    pub canvas: Option<Canvas>,
    pub point: POINT,
    pub animating: bool,
    needs_upload: bool,
    motion: Motion,
}

impl Layer {
    pub(super) fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            canvas: None,
            point: POINT::default(),
            animating: false,
            needs_upload: true,
            motion: Motion::default(),
        }
    }

    pub(super) fn hide(&mut self) {
        if self.canvas.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.animating = false;
        self.needs_upload = true;
    }
}

fn place(anchor: POINT, work: RECT, dpi: f32, w: f32, h: f32) -> (POINT, SIZE, f32, bool) {
    // 预留动画的最大位移，画布本身已包含 10 DIP 的阴影。
    let scale = dpi
        .min((work.right - work.left) as f32 / w.max(1.))
        .min((work.bottom - work.top) as f32 / (h + 10.).max(1.))
        .max(0.25);
    let size = SIZE {
        cx: (w * scale).round().max(1.) as i32,
        cy: (h * scale).round().max(1.) as i32,
    };
    let gap = (5. * scale).round() as i32;
    let axis = |at: i32, start: i32, end: i32, span: i32| {
        let flip = at - gap + span > end && at - start > end - at;
        let p = if flip { at - span + gap } else { at - gap };
        (p.clamp(start, (end - span).max(start)), flip)
    };
    let (x, _) = axis(anchor.x, work.left, work.right, size.cx);
    let (y, above) = axis(anchor.y, work.top + gap, work.bottom - gap, size.cy);
    (POINT { x, y }, size, scale, above)
}

impl App {
    pub(super) fn menu_screen(&self, anchor: POINT) -> (RECT, f32) {
        let mut dpi = self.canvas.dpi;
        let mut work = self.screen;
        unsafe {
            let monitor = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                work = info.rcWork;
            }
            let (mut dx, mut dy) = (96, 96);
            if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                dpi = dx as f32 / 96. * self.s.dec("Scale");
            }
        }
        (work, dpi)
    }

    fn paint_file_menu(&mut self) -> windows_core::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(((x, y), w, h)) = file.menu_layout().filter(|_| file.menu_fresh()) {
            let Some(host) = &self.popup else {
                return Ok(());
            };
            let pb = os::bounds(self.panel);
            let origin_x = if pb.right > pb.left { pb.left } else { self.point.x };
            let origin_y = if pb.bottom > pb.top { pb.top } else { self.point.y };
            let anchor = POINT {
                x: origin_x + (x * host.dpi).round() as i32,
                y: origin_y + (y * host.dpi).round() as i32,
            };
            let (work, dpi) = self.menu_screen(anchor);
            let (point, size, scale, above) = place(anchor, work, dpi, w, h);
            let mut c = Canvas::new(size.cx, size.cy, scale)?;
            apply_canvas_theme(&mut c, &self.s);
            // 在同一个窗口切换更多选项或翻页，无需重播入场。
            self.flyout.motion = if self.flyout.canvas.is_none() {
                Motion::new(self.s.num("AnimationDurationMs"), above)
            } else {
                Motion::new(0, above)
            };
            self.flyout.canvas = Some(c);
            self.flyout.point = point;
        }
        if let (Some(c), Some(file)) = (&self.flyout.canvas, &mut self.file) {
            c.start();
            file.draw_menu(c);
            c.end()?;
            self.flyout.needs_upload = true;
        }
        Ok(())
    }

    pub(super) fn file_menu_event(&mut self, msg: u32, w: WPARAM, cursor: POINT) {
        let (Some(c), Some(file)) = (&self.flyout.canvas, &mut self.file) else {
            return;
        };
        if file.menu_closing() || msg == files::WM_DRAG {
            return;
        }
        // 捕获在文件面板上，命中以菜单当前帧的屏幕位置和缩放为准。
        let bounds = os::bounds(self.flyout.hwnd);
        let x = (cursor.x - bounds.left) as f32 / c.dpi;
        let y = (cursor.y - bounds.top) as f32 / c.dpi;
        if msg == WM_MOUSEMOVE && !file.needs_motion(x, y) {
            return;
        }
        file.event(msg, w, LPARAM(0), x, y, &mut self.store.s);
        self.sync_file_menu();
    }

    pub(super) fn sync_file_menu(&mut self) {
        let Some(file) = &self.file else { return };
        if file.menu_layout().is_none() {
            self.finish_file_menu();
            return;
        }
        let first = self.flyout.canvas.is_none();
        if file.menu_closing() {
            if self.flyout.canvas.is_none()
                || !self.flyout.motion.close(self.s.num("AnimationDurationMs"))
            {
                self.finish_file_menu();
                return;
            }
        } else {
            if !self.store.isolated && !unsafe { IsWindowVisible(self.panel).as_bool() } {
                self.finish_file_menu();
                return;
            }
            if let Err(e) = self.paint_file_menu() {
                log(e);
                self.finish_file_menu();
                return;
            }
            self.hover_since = None;
            self.outside = None;
        }
        self.step_file_menu(Instant::now());
        unsafe {
            if first
                && self.flyout.canvas.is_some()
                && IsWindowVisible(self.panel).as_bool()
                && let Err(e) = SetWindowPos(
                    self.flyout.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                )
            {
                log(e);
                self.finish_file_menu();
            }
        }
        self.schedule();
    }

    pub(super) fn step_file_menu(&mut self, now: Instant) {
        let layer = &mut self.flyout;
        let Some(c) = &layer.canvas else { return };
        let (point, alpha, done) = layer.motion.frame(now, layer.point, c.dpi);
        layer.animating = !done;
        if !done || !layer.motion.closing() {
            let res = if std::mem::take(&mut layer.needs_upload) {
                c.present(layer.hwnd, point, alpha)
            } else {
                c.reposition(layer.hwnd, point, alpha)
            };
            match res {
                Ok(()) => return,
                Err(e) => log(e),
            }
        }
        self.finish_file_menu();
    }

    fn finish_file_menu(&mut self) {
        self.flyout.hide();
        let before = self.store.s.clone();
        let close = self
            .file
            .as_mut()
            .is_some_and(|f| f.finish_menu(&mut self.store.s));
        self.after_panel_event(Some(before), close, WM_LBUTTONUP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_reversal_starts_at_the_last_presented_frame() {
        let now = Instant::now();
        let p = POINT { x: 50, y: 100 };
        for above in [false, true] {
            let mut motion = Motion::new(180, above);
            let (first, alpha, _) = motion.frame(now, p, 1.75);
            assert_eq!(first.y > p.y, above);
            let mid = motion.frame(now + ms(45), p, 1.75);
            assert!(alpha < mid.1 && mid.1 < 255);
            assert!(motion.close(180));
            assert_eq!(motion.frame(now + ms(55), p, 1.75), mid);
            let (_, alpha, done) = motion.frame(now + ms(200), p, 1.75);
            assert!(done && alpha == 0);
        }
        let mut off = Motion::new(0, false);
        assert_eq!(off.frame(now, p, 2.), (p, 255, true));
        assert!(!off.close(0));
    }

    #[test]
    fn menus_fit_at_monitor_edges_even_with_negative_coordinates() {
        for dpi in [1., 1.25, 1.5, 2., 3.] {
            let r = RECT {
                left: -1280,
                top: -200,
                right: 0,
                bottom: 500,
            };
            for x in [-1280, -780, -1] {
                for y in [-200, 70, 499] {
                    let (p, size, scale, above) = place(POINT { x, y }, r, dpi, 266., 480.);
                    assert!(p.x >= r.left && p.x + size.cx <= r.right);
                    assert!(p.y >= r.top && p.y + size.cy <= r.bottom);
                    assert!(scale <= dpi);
                    if y == 499 {
                        assert!(above);
                    }
                    if y == -200 {
                        assert!(!above);
                    }
                }
            }
        }
    }
}
