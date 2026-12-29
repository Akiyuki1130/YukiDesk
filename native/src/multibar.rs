//! 原生多屏混合 DPI 独立顶栏管理器：
//! 主屏继续由 `App.bar` 承载（保持既有单测与 `--smoke` 零回归），
//! 当用户开启“全部显示器”模式时，为每块副屏创建独立 `SecondaryBar`，共享内核采样零重复开销。
use crate::{
    audio, bar, clock,
    config::Pref,
    draw::Canvas,
    glass::Glass,
    metrics, os, platform,
};
use serde_json::Value;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::*, UI::WindowsAndMessaging::*},
    core::{PCWSTR, w},
};

pub struct SecondaryBar {
    pub hwnd: HWND,
    pub device: String,
    pub screen: RECT,
    pub canvas: Canvas,
    pub use_dcomp: bool,
    pub dcomp: Option<crate::render_gpu::DCompSurface>,
    dcomp_retry: Option<Instant>,
    pub glass: Glass,
    pub music: bar::MusicBarState,
    pub target: Option<crate::files::DropTarget>,
    pub pills: Vec<bar::Pill>,
    pub overflow: Vec<bar::Pill>,
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    pub reserved: bool,
    pub covered: bool,
    pub covered_since: Option<Instant>,
    pub dirty: bool,
    last_hash: u64,
}

impl Drop for SecondaryBar {
    fn drop(&mut self) {
        self.target = None;
        self.dcomp = None;
        os::reserve_on(self.hwnd, self.screen, &mut self.reserved, 0);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl SecondaryBar {
    fn create(
        hinstance: HINSTANCE,
        class: PCWSTR,
        device: String,
        screen: RECT,
        s: &Value,
        isolated: bool,
    ) -> windows_core::Result<Self> {
        // 先创建 Canvas，避免 CreateWindowExW 成功后构造失败泄漏孤儿 HWND。
        let canvas = Canvas::new(1, 1, 1.)?;
        let use_dcomp = !isolated && s.yes("GpuAccel") && crate::render_gpu::dcomp_ready();
        let ex = if use_dcomp {
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
        } else {
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
        };
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                class,
                w!("YukiDesk · 副屏顶栏"),
                WS_POPUP,
                screen.left,
                screen.top,
                (screen.right - screen.left).max(1),
                46,
                None,
                None,
                Some(hinstance),
                None,
            )?
        };
        let target = (!isolated).then(|| crate::files::DropTarget::register(hwnd).ok()).flatten();
        let dcomp = if use_dcomp {
            crate::render_gpu::with_engine(|eng| {
                eng.create_dcomp_surface(hwnd, (screen.right - screen.left).max(1) as u32, 46)
                    .ok()
            })
            .flatten()
        } else {
            None
        };
        let mut bar = Self {
            hwnd,
            device,
            screen,
            canvas,
            use_dcomp,
            dcomp,
            dcomp_retry: None,
            glass: Glass::default(),
            music: bar::MusicBarState::default(),
            target,
            pills: Vec::new(),
            overflow: Vec::new(),
            hover: None,
            pressed: None,
            reserved: false,
            covered: false,
            covered_since: None,
            dirty: true,
            last_hash: 0,
        };
        bar.resize(s, isolated);
        if !isolated {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            platform::pin(hwnd, false);
        }
        Ok(bar)
    }

    pub fn resize(&mut self, s: &Value, isolated: bool) {
        let r = self.screen;
        let w = (r.right - r.left).max(1);
        unsafe {
            let dpi = os::dpi_for_rect(r) * s.dec("Scale");
            let h = (bar::bar_height(s) * dpi).round().max(1.) as i32;
            let _ = SetWindowPos(
                self.hwnd,
                None,
                r.left,
                r.top,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if self.canvas.dib.size != (SIZE { cx: w, cy: h }) || self.canvas.dpi != dpi {
                if let Ok(c) = Canvas::new(w, h, dpi) {
                    self.canvas = c;
                    self.dirty = true;
                }
            }
            let reserve_h = if !isolated && s.yes("ReserveDesktopSpace") {
                (s.num("DesktopSpaceHeight") as f32 * dpi) as i32
            } else {
                0
            };
            os::reserve_on(self.hwnd, r, &mut self.reserved, reserve_h);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        s: &Value,
        folders: &[String],
        folders_loaded: bool,
        a: &audio::Snapshot,
        m: &metrics::Snapshot,
        clock: &clock::Clock,
        widgets: &[crate::modules::WidgetState],
        dark: bool,
        dynamic_accent: Option<u32>,
        opened: Option<&bar::Pill>,
        panel_screen: RECT,
    ) -> bool {
        if self.covered {
            return false;
        }
        self.canvas.apply_theme_params(
            dark,
            s.num("ThemePreset"),
            dynamic_accent,
            s.str("UiFontFamily"),
        );
        let c = &self.canvas;
        let (pills, overflow) = bar::arrange(
            bar::build_with_widgets(c, s, folders, a, m, clock, widgets, folders_loaded),
            c.w,
        );
        let active = (panel_screen == self.screen)
            .then(|| {
                opened.and_then(|open| {
                    pills
                        .iter()
                        .position(|p| p.id == open.id && p.path == open.path)
                })
            })
            .flatten();
        let mut h = DefaultHasher::new();
        for p in &pills {
            p.id.hash(&mut h);
            p.name.hash(&mut h);
            p.path.hash(&mut h);
            p.x.to_bits().hash(&mut h);
            p.width.to_bits().hash(&mut h);
        }
        self.hover.hash(&mut h);
        active.hash(&mut h);
        self.pressed.hash(&mut h);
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
            .map(|cv| std::sync::Arc::as_ptr(cv) as usize)
            .hash(&mut h);
        for b in a.bands {
            b.to_bits().hash(&mut h);
        }
        self.glass.revision().hash(&mut h);
        dark.hash(&mut h);
        dynamic_accent.hash(&mut h);
        if let Some((r, txt)) = self.target.as_ref().and_then(|t| t.active()) {
            (r.left, r.top, r.right, r.bottom, txt).hash(&mut h);
        }
        let fp = h.finish();
        if !self.dirty && fp == self.last_hash && !self.music.needs_frame() {
            return false;
        }
        self.last_hash = fp;
        if let Some(target) = &self.target {
            let bh = bar::bar_height(s);
            target.update(
                pills
                    .iter()
                    .filter(|v| matches!(v.id, "folders" | "recycle") && !v.path.is_empty())
                    .map(|v| (v.zone_rect_in(c.dpi, bh), v.path.clone()))
                    .collect(),
                s.yes("CopyOnFolderDrop"),
            );
        }
        self.pills = pills;
        self.overflow = overflow;
        self.dirty = false;
        // 将到期 DComp 重建前置到 paint 之前，避免恢复首帧走软件绘底色又被 Pass 0 叠加造成双叠闪烁。
        if self.use_dcomp
            && self.dcomp.is_none()
            && self.dcomp_retry.is_none_or(|t| Instant::now() >= t)
        {
            self.dcomp = crate::render_gpu::with_engine(|eng| {
                eng.create_dcomp_surface(
                    self.hwnd,
                    c.dib.size.cx as u32,
                    c.dib.size.cy as u32,
                )
                .ok()
            })
            .flatten();
            if self.dcomp.is_none() {
                self.dcomp_retry = Some(Instant::now() + Duration::from_millis(500));
            } else {
                self.dcomp_retry = None;
            }
        }
        let use_dcomp = self.dcomp.is_some();
        let mut batch = Vec::new();
        c.start();
        bar::paint_with_music_batch(
            c,
            s,
            &self.glass,
            &self.pills,
            self.hover,
            active,
            self.pressed,
            a,
            &mut self.music,
            use_dcomp.then_some(&mut batch),
        );
        if let Some(target) = &self.target {
            crate::panels::feedback(c, target);
        }
        let mut need_global_reset = false;
        if c.end().is_ok() {
            if self.use_dcomp {
                if let Some(surface) = self.dcomp.as_mut() {
                    let src = self.glass.gpu_frame_source(s, c.dpi);
                    let (fk, sharp_opt) = match src {
                        Some((k, bytes, sw, sh, br)) => (k, Some((bytes, sw, sh, br))),
                        None => (0, None),
                    };
                    let bar_bg = bar::dcomp_bar_bg_premul(s);
                    let ok = crate::render_gpu::with_engine(|eng| {
                        eng.present_dcomp_bar(
                            surface,
                            fk,
                            sharp_opt,
                            &batch,
                            bar_bg,
                            c.dib.bytes(),
                            c.dib.size.cx as u32,
                            c.dib.size.cy as u32,
                        )
                        .is_ok()
                    })
                    .unwrap_or(false);
                    if !ok {
                        // 上抛给 App 统一清理全屏旧 IDCompositionTarget 再重建引擎，避免主副屏乒乓互炸。
                        need_global_reset = true;
                    }
                }
            } else {
                let pt = POINT {
                    x: self.screen.left,
                    y: self.screen.top,
                };
                let _ = c.present(self.hwnd, pt, 255);
            }
        }
        need_global_reset
    }

    pub fn hit(&self, screen_pt: POINT) -> Option<usize> {
        let x = (screen_pt.x - self.screen.left) as f32 / self.canvas.dpi;
        let y = (screen_pt.y - self.screen.top) as f32 / self.canvas.dpi;
        self.pills.iter().position(|p| p.hit_in(x, y, self.canvas.h))
    }
}

#[derive(Default)]
pub struct MultiBar {
    pub bars: Vec<SecondaryBar>,
}

impl MultiBar {
    /// 按配置 `BarDisplayMode`（0 仅主屏 / 1 全部显示器）同步副屏顶栏实例，支持热插拔。
    pub fn sync(
        &mut self,
        hinstance: HINSTANCE,
        class: PCWSTR,
        primary: RECT,
        s: &Value,
        hidden: bool,
        isolated: bool,
    ) {
        if hidden || isolated || s.num("BarDisplayMode") != 1 {
            self.bars.clear();
            return;
        }
        let targets: Vec<(String, RECT)> = os::monitors()
            .into_iter()
            .filter(|(_, r)| *r != primary)
            .collect();
        self.bars
            .retain(|b| targets.iter().any(|(d, r)| d == &b.device && *r == b.screen));
        for (dev, rect) in targets {
            if let Some(existing) = self.bars.iter_mut().find(|b| b.device == dev) {
                existing.screen = rect;
                existing.resize(s, isolated);
            } else if let Ok(created) =
                SecondaryBar::create(hinstance, class, dev, rect, s, isolated)
            {
                self.bars.push(created);
            }
        }
    }

    pub fn find_mut(&mut self, hwnd: HWND) -> Option<&mut SecondaryBar> {
        self.bars.iter_mut().find(|b| b.hwnd == hwnd)
    }

    pub fn has(&self, hwnd: HWND) -> bool {
        self.bars.iter().any(|b| b.hwnd == hwnd)
    }

    pub fn set_visible(&mut self, show: bool, s: &Value, isolated: bool) {
        for b in &mut self.bars {
            unsafe {
                let _ = ShowWindow(b.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if show {
                b.resize(s, isolated);
                platform::pin(b.hwnd, false);
            } else {
                os::reserve_on(b.hwnd, b.screen, &mut b.reserved, 0);
            }
        }
    }

    pub fn reset_reserved(&mut self, s: &Value, isolated: bool) {
        for b in &mut self.bars {
            b.reserved = false;
            b.resize(s, isolated);
        }
    }

    pub fn poll_glass_and_cover(&mut self, s: &Value, second: bool, now: Instant) -> (bool, bool) {
        let mut any_changed = false;
        let mut cover_toggled = false;
        let use_glass = s.num("PillMaterial") >= 3;
        for b in &mut self.bars {
            if second {
                let cov = s.yes("EcoWhenCovered") && platform::covered(b.hwnd);
                if cov != b.covered {
                    b.covered = cov;
                    b.covered_since = cov.then_some(now);
                    b.dirty = true;
                    cover_toggled = true;
                } else if b
                    .covered_since
                    .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(45))
                {
                    b.glass.sleep();
                }
            }
            if !b.covered && use_glass {
                let pt = POINT {
                    x: b.screen.left,
                    y: b.screen.top,
                };
                if b.glass
                    .sample_with_batch(b.hwnd, pt, &b.canvas, s, false, b.dcomp.is_some())
                {
                    any_changed = true;
                }
            }
        }
        (any_changed, cover_toggled)
    }

    pub fn any_music_frame(&self) -> bool {
        self.bars
            .iter()
            .any(|b| !b.covered && b.music.needs_frame())
    }

    pub fn next_glass_delay(&self, now: Instant) -> Option<u32> {
        self.bars
            .iter()
            .filter(|b| !b.covered)
            .filter_map(|b| b.glass.next_delay(now))
            .min()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_all(
        &mut self,
        s: &Value,
        folders: &[String],
        folders_loaded: bool,
        a: &audio::Snapshot,
        m: &metrics::Snapshot,
        clock: &clock::Clock,
        widgets: &[crate::modules::WidgetState],
        dark: bool,
        dynamic_accent: Option<u32>,
        opened: Option<&bar::Pill>,
        panel_screen: RECT,
    ) -> bool {
        let mut need_reset = false;
        for b in &mut self.bars {
            if b.render(
                s,
                folders,
                folders_loaded,
                a,
                m,
                clock,
                widgets,
                dark,
                dynamic_accent,
                opened,
                panel_screen,
            ) {
                need_reset = true;
            }
        }
        need_reset
    }

    pub fn clear_all_dcomp(&mut self) {
        for b in &mut self.bars {
            b.dcomp = None;
            b.dcomp_retry = None;
            b.dirty = true;
        }
    }

    pub fn clear_music_caches(&mut self) {
        for b in &mut self.bars {
            b.music.clear();
        }
    }

    /// 锁屏解锁或睡眠恢复后同步清除副屏遮挡状态并触发重绘。
    pub fn on_resume(&mut self) {
        for b in &mut self.bars {
            b.covered = false;
            b.covered_since = None;
            b.dirty = true;
        }
    }

    pub fn any_hovered(&self) -> bool {
        self.bars
            .iter()
            .any(|b| b.hover.is_some() || b.pressed.is_some())
    }

    pub fn any_drop_active(&self) -> bool {
        self.bars
            .iter()
            .any(|b| b.target.as_ref().is_some_and(|t| t.active().is_some()))
    }

    pub fn release_all_glass(&mut self) {
        for b in &mut self.bars {
            b.glass.sleep();
        }
    }

    /// 胶囊材质切回纯色时彻底释放副屏玻璃状态并撤销 `WDA_EXCLUDEFROMCAPTURE`，避免截屏/录屏中副屏隐身。
    pub fn reset_all_glass(&mut self) {
        for b in &mut self.bars {
            b.glass = Default::default();
            unsafe {
                let _ = SetWindowDisplayAffinity(b.hwnd, WDA_NONE);
            }
        }
    }

    pub fn mark_all_dirty(&mut self) {
        for b in &mut self.bars {
            b.dirty = true;
        }
    }

    pub fn pin_all(&self) {
        for b in &self.bars {
            if !b.covered {
                platform::pin(b.hwnd, false);
            }
        }
    }
}
