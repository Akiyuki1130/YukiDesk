//! 切页时只排版一次新内容。动画使用同一个 Direct2D 目标的位图，结束就释放。
use super::{Canvas, Pref, Settings, Value, mix};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

pub struct Transition {
    page: Option<ID2D1Bitmap>,
    start: Instant,
    duration: Duration,
    direction: f32,
    offset: f32,
    bottom: f32,
}
impl Transition {
    pub(super) fn source_x(&self, x: f32, y: f32) -> f32 {
        if x >= 208. && (58. ..self.bottom).contains(&y) {
            x - self.offset
        } else {
            x
        }
    }
}
fn ease(elapsed: Duration, duration: Duration) -> f32 {
    let t = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
    // 保留用户指定的时长。减缓前半程，避免 10 DIP 的位移过早取整为零。
    1. - (1. - t).powf(2.2)
}

struct Moving {
    from: f32,
    target: f32,
    start: Instant,
    duration: Duration,
    positions: Vec<(f32, f32, bool)>,
}
impl Moving {
    fn value(&self, now: Instant) -> f32 {
        self.from
            + (self.target - self.from)
                * ease(now.saturating_duration_since(self.start), self.duration)
    }
}

#[derive(Default)]
pub(super) struct Switches {
    moves: HashMap<String, Moving>,
    layer: Option<ID2D1Bitmap>,
    pub(super) clip: Option<(f32, f32)>,
}

fn toggle(c: &Canvas, x: f32, y: f32, progress: f32, hover: bool) {
    let off = mix(c.line, c.fg, if hover { 0.33 } else { 0.12 });
    let thumb = if c.dark {
        mix(0xffffff, 0x522811, progress)
    } else {
        0xffffff
    };
    c.fill(x, y, 36., 20., 10., mix(off, c.accent, progress));
    c.fill(x + 3. + 16. * progress, y + 3., 14., 14., 7., thumb);
}

impl Switches {
    pub(super) fn draw(&mut self, c: &Canvas, x: f32, y: f32, on: bool, id: &str, hover: bool) {
        if let Some(m) = self.moves.get_mut(id) {
            // 搜索页可能同时命中模块布局和对应的显示开关。
            m.positions.push((x, y, hover));
        } else {
            toggle(c, x, y, if on { 1. } else { 0. }, hover)
        }
    }
}

impl Settings {
    pub fn animating(&self) -> bool {
        self.anim.is_some() || !self.switches.moves.is_empty()
    }
    pub fn needs_frame(&self) -> bool {
        self.animating() || self.input.blink_due() || self.toast_needs_redraw()
    }
    pub fn stop_motion(&mut self) {
        self.anim = None;
        self.switches = Switches::default();
    }
    pub fn transition(&mut self, target: usize, millis: i32) {
        let current = self.guide.unwrap_or(self.page);
        if current == target && self.query.is_empty() && self.picker.is_none() {
            self.stop_motion();
            return;
        }
        self.slide(current < target, millis);
    }
    pub(super) fn slide(&mut self, forward: bool, millis: i32) {
        self.stop_motion();
        if millis <= 0 {
            return;
        }
        self.anim = Some(Transition {
            page: None,
            start: Instant::now(),
            duration: Duration::from_millis(millis as u64),
            direction: if forward { 1. } else { -1. },
            offset: 0.,
            bottom: 0.,
        });
    }
    pub fn track_switches(&mut self, old: &Value, s: &Value) {
        let millis = s.num("AnimationDurationMs").clamp(0, 210);
        if millis == 0 || self.editor.is_some() || self.keys {
            self.stop_motion();
            return;
        }
        let now = Instant::now();
        for hit in &self.hits {
            let Some(key) = hit.id.strip_prefix('?') else {
                continue;
            };
            if old.yes(key) == s.yes(key) {
                continue;
            }
            self.anim = None;
            let target = if s.yes(key) { 1. } else { 0. };
            let from = self
                .switches
                .moves
                .get(&hit.id)
                .map_or(1. - target, |m| m.value(now));
            self.switches.moves.insert(
                hit.id.clone(),
                Moving {
                    from,
                    target,
                    start: now,
                    duration: Duration::from_millis(millis as u64),
                    positions: Vec::new(),
                },
            );
        }
    }
    pub fn render(
        &mut self,
        c: &Canvas,
        s: &Value,
        folders: &[String],
    ) -> windows_core::Result<()> {
        if self.editor.is_some() || self.keys {
            self.stop_motion()
        }
        self.switches.clip = None;
        for item in self.switches.moves.values_mut() {
            item.positions.clear()
        }
        c.start();
        self.draw(c, s, folders);
        c.end()?;
        self.switches.moves.retain(|_, m| !m.positions.is_empty());
        if let Some(a) = self.anim.as_mut() {
            let first = a.page.is_none();
            a.page = c.snapshot();
            if first {
                a.start = Instant::now();
                a.bottom = c.h - if self.guide.is_some() { 78. } else { 18. };
            }
            if a.page.is_none() {
                self.anim = None
            }
        } else if !self.switches.moves.is_empty() {
            self.switches.layer = c.snapshot();
            if self.switches.layer.is_none() {
                self.stop_motion();
                c.start();
                self.draw(c, s, folders);
                return c.end();
            }
        } else {
            self.switches.layer = None;
        }
        if self.animating() {
            self.next_frame(c)?
        }
        Ok(())
    }
    pub fn next_frame(&mut self, c: &Canvas) -> windows_core::Result<()> {
        self.frame_at(c, Instant::now())
    }
    fn frame_at(&mut self, c: &Canvas, now: Instant) -> windows_core::Result<()> {
        if let Some(a) = &mut self.anim
            && let Some(page) = &a.page
        {
            let elapsed = now.saturating_duration_since(a.start);
            let t = ease(elapsed, a.duration);
            // 首帧就替换旧页。正文以整物理像素滑入，导航、页眉、滚动条和向导按钮固定。
            a.offset = (10. * a.direction * (1. - t) * c.dpi).round() / c.dpi;
            c.start();
            c.blit(page, 0.);
            if a.offset != 0. {
                let height = a.bottom - 58.;
                c.fill(208., 58., c.w - 226., height, 0., c.bg);
                c.clip(220. + a.offset, 58., c.w - 248., height);
                c.blit(page, a.offset);
                c.unclip();
            } else {
                self.anim = None;
            }
            return c.end();
        }
        if let Some(layer) = &self.switches.layer {
            c.start();
            c.blit(layer, 0.);
            if let Some((top, height)) = self.switches.clip {
                c.clip(200., top, c.w - 201., height)
            }
            let mut done = true;
            for m in self.switches.moves.values() {
                for &(x, y, hover) in &m.positions {
                    toggle(c, x, y, m.value(now), hover);
                    done &= now.saturating_duration_since(m.start) >= m.duration;
                }
            }
            if self.switches.clip.is_some() {
                c.unclip()
            }
            if done {
                self.switches = Switches::default()
            }
            return c.end();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sliding_body_matches_the_new_page_from_the_first_frame() {
        let s = crate::config::defaults(std::path::Path::new(r"C:\yuki-test"));
        for dpi in [1., 1.25, 1.5, 2.] {
            let c = Canvas::new((900. * dpi) as _, (642. * dpi) as _, dpi).unwrap();
            let mut ui = Settings::default();
            ui.go(3);
            ui.render(&c, &s, &[]).unwrap();
            let expected = c.dib.bytes().to_vec();
            let px = |v: f32| (v * dpi).round() as usize;
            let stride = c.dib.size.cx as usize * 4;
            for previous in [0, 6] {
                ui.go(previous);
                ui.render(&c, &s, &[]).unwrap();
                ui.transition(3, 180);
                ui.go(3);
                ui.render(&c, &s, &[]).unwrap();
                let start = ui.anim.as_ref().unwrap().start;
                for ms in [0, 50, 90, 120] {
                    ui.frame_at(&c, start + Duration::from_millis(ms)).unwrap();
                    let offset = ui.anim.as_ref().unwrap().offset;
                    assert_eq!(offset > 0., previous < 3);
                    assert_eq!(ui.hit(791.5 + offset, 160.), "folderView:1");
                    assert_eq!(ui.hit(13., 151.), "page:0");
                    let dx = (offset * dpi).round() as isize * 4;
                    let frame = c.dib.bytes();
                    let width = px(648.) * 4;
                    for y in px(77.)..px(617.) {
                        let src = y * stride + px(222.) * 4;
                        let dst = src.checked_add_signed(dx).unwrap();
                        assert!(
                            expected[src..src + width] == frame[dst..dst + width],
                            "dpi={dpi} previous={previous} ms={ms} row={y}"
                        );
                    }
                }
                ui.stop_motion();
            }
        }
    }
    #[test]
    fn clipped_guide_controls_do_not_intercept_navigation() {
        let c = Canvas::new(900, 642, 1.).unwrap();
        let mut s = Value::Null;
        crate::config::normalize(&mut s, std::path::Path::new(r"C:\yuki-test"));
        let mut ui = Settings {
            guide: Some(2),
            ..Default::default()
        };
        ui.transition(3, 180);
        ui.guide = Some(3);
        ui.go(1);
        ui.scroll = 30.;
        ui.render(&c, &s, &[]).unwrap();
        assert_eq!(ui.hit(800., 595.), "next");
        assert_eq!(ui.hit(800., 575.), "");
        assert_eq!(ui.hit(800., 102.), "");
        assert_eq!(ui.hit(800., 118.), "?ShowPower");
    }
    #[test]
    fn cached_page_and_switch_end_on_the_final_frame() {
        let c = Canvas::new(900, 642, 1.).unwrap();
        let mut ui = Settings::default();
        let mut s = crate::config::defaults(std::path::Path::new(r"C:\yuki-test"));
        ui.go(1);
        ui.render(&c, &s, &[]).unwrap();
        let old = s.clone();
        s["AutoStart"] = true.into();
        ui.track_switches(&old, &s);
        ui.render(&c, &s, &[]).unwrap();
        for m in ui.switches.moves.values_mut() {
            m.start -= Duration::from_secs(1)
        }
        ui.next_frame(&c).unwrap();
        assert!(!ui.animating());
        let final_switch = c.dib.bytes().to_vec();
        ui.render(&c, &s, &[]).unwrap();
        assert!(final_switch == c.dib.bytes());
        ui.transition(3, 180);
        ui.go(3);
        ui.render(&c, &s, &[]).unwrap();
        assert_eq!(ui.hit(830., 160.), "folderView:1");
        ui.anim.as_mut().unwrap().start -= Duration::from_secs(1);
        ui.next_frame(&c).unwrap();
        assert!(!ui.animating());
        let final_page = c.dib.bytes().to_vec();
        ui.render(&c, &s, &[]).unwrap();
        assert!(final_page == c.dib.bytes());
        ui.guide = Some(2);
        ui.go(1);
        ui.render(&c, &s, &[]).unwrap();
        assert_eq!(ui.hit(760., 200.), "folderView:0");
        ui.transition(4, 0);
        assert!(!ui.animating());
    }
    #[test]
    fn easing_stays_bounded_on_slow_frames() {
        let d = Duration::from_millis(180);
        assert_eq!(ease(Duration::ZERO, d), 0.);
        assert_eq!(ease(d * 2, d), 1.);
        assert!((0.77..0.80).contains(&ease(d / 2, d)));
        assert_eq!(ease(d, d), 1.);
    }
    #[test]
    fn reversed_switch_starts_at_last_position() {
        let now = Instant::now();
        let duration = Duration::from_millis(180);
        let forward = Moving {
            start: now,
            duration,
            target: 1.,
            from: 0.,
            positions: Vec::new(),
        };
        let middle = now + duration / 3;
        assert!((0.58..0.61).contains(&forward.value(middle)));
        let reverse = Moving {
            start: middle,
            from: forward.value(middle),
            target: 0.,
            positions: Vec::new(),
            duration,
        };
        assert_eq!(forward.value(middle), reverse.value(middle));
        assert_eq!(reverse.value(middle + duration), 0.);
    }
}
