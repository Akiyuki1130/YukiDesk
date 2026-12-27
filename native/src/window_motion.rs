//! 设置窗口与主弹窗的物理动效引擎：支持固定坐标淡入退场、阻尼弹簧与灵动岛式跨面板形变。
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{POINT, RECT};

/// 阻尼谐振子弹簧（半隐式固定步长积分，任意帧率稳定不发散且支持中途换目标速度继承）。
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    pub fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.,
            target: initial,
            stiffness,
            damping,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    #[allow(dead_code)]
    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.;
    }

    pub fn settled(&self) -> bool {
        (self.target - self.value).abs() < 0.35 && self.velocity.abs() < 2.0
    }

    pub fn advance(&mut self, dt_secs: f32) -> bool {
        let mut remaining = dt_secs.clamp(0., 0.08);
        while remaining > 0. {
            let h = remaining.min(1. / 240.);
            let force = (self.target - self.value) * self.stiffness;
            let accel = force - self.velocity * self.damping;
            self.velocity += accel * h;
            self.value += self.velocity * h;
            remaining -= h;
        }
        if self.settled() {
            self.value = self.target;
            self.velocity = 0.;
            true
        } else {
            false
        }
    }
}

/// 灵动岛式跨面板形变动画 2.0：水平弹簧位移 + 垂直微弹性 + 内容平滑 Cross-fade。
pub(super) struct PanelMorph {
    spring_x: Spring,
    spring_h: Spring,
    last: Instant,
    fade_start: Instant,
    fade_ms: f32,
}

impl PanelMorph {
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        from_x: i32,
        to_x: i32,
        _from_w: i32,
        _to_w: i32,
        from_h: i32,
        to_h: i32,
        prev: Option<&Self>,
        duration_ms: i32,
    ) -> Option<Self> {
        if duration_ms <= 0 {
            return None;
        }
        let now = Instant::now();
        let mut spring_x = prev
            .map(|p| p.spring_x)
            .unwrap_or_else(|| Spring::new(from_x as f32, 340., 34.));
        let mut spring_h = prev
            .map(|p| p.spring_h)
            .unwrap_or_else(|| Spring::new(from_h as f32, 320., 33.));
        spring_x.set_target(to_x as f32);
        spring_h.set_target(to_h as f32);
        Some(Self {
            spring_x,
            spring_h,
            last: now,
            fade_start: now,
            fade_ms: (duration_ms as f32 * 0.72).clamp(60., 160.),
        })
    }

    pub fn frame(&mut self, now: Instant, target_y: i32) -> (POINT, u8, bool) {
        let dt = now.saturating_duration_since(self.last).as_secs_f32();
        self.last = now;
        let sx = self.spring_x.advance(dt);
        let sh = self.spring_h.advance(dt);
        let settled = sx && sh;
        let fade_t = (now.saturating_duration_since(self.fade_start).as_secs_f32() * 1000.
            / self.fade_ms)
            .clamp(0., 1.);
        let alpha = (180. + 75. * (1. - (1. - fade_t).powi(2))).round() as u8;
        let done = settled && fade_t >= 1.;
        // 结合高度形变带来极轻微垂直微弹性（≤4px）
        let dy = ((self.spring_h.target - self.spring_h.value) * 0.025).clamp(-4., 4.) as i32;
        (
            POINT {
                x: self.spring_x.value.round() as i32,
                y: target_y - dy,
            },
            if done { 255 } else { alpha },
            done,
        )
    }
}

pub(super) struct WindowMotion {
    anchor: POINT,
    start: Option<Instant>,
    duration: Duration,
    from: f32,
    visible: f32,
    pub closing: bool,
}

impl WindowMotion {
    pub fn begin(
        previous: Option<&Self>,
        bounds: RECT,
        closing: bool,
        limit_ms: i32,
    ) -> Option<Self> {
        let anchor = previous.map_or(
            POINT {
                x: bounds.left,
                y: bounds.top,
            },
            |m| m.anchor,
        );
        let from = previous.map_or(if closing { 1. } else { 0. }, |m| m.visible);
        let distance = if closing { from } else { 1. - from };
        let millis = limit_ms.clamp(0, if closing { 135 } else { 180 });
        let duration = Duration::from_millis((millis as f32 * distance).ceil() as u64);
        (!duration.is_zero()).then_some(Self {
            anchor,
            start: None,
            duration,
            from,
            visible: from,
            closing,
        })
    }

    pub fn frame(&mut self, now: Instant, dpi: f32) -> (POINT, u8, bool) {
        // 首次排版和创建 DirectWrite 资源的耗时不计入动画。
        let elapsed = now.saturating_duration_since(*self.start.get_or_insert(now));
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).min(1.);
        self.visible = if self.closing {
            self.from * (1. - t * t)
        } else {
            1. - (1. - self.from) * (1. - t).powi(3)
        };
        let mut position = self.anchor;
        position.y += (6. * dpi * (1. - self.visible)).round() as i32;
        (
            position,
            (255. * self.visible).round() as u8,
            elapsed >= self.duration,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ms;

    #[test]
    fn spring_converges_and_preserves_velocity_on_retarget() {
        let mut sp = Spring::new(0., 340., 34.);
        sp.set_target(100.);
        for _ in 0..8 {
            sp.advance(1. / 60.);
        }
        assert!(sp.value > 20. && sp.velocity > 0.);
        let mid_v = sp.velocity;
        sp.set_target(40.);
        sp.advance(1. / 120.);
        // 换目标瞬间不会跳变位置，速度连续过渡
        assert!(sp.velocity < mid_v);
        let mut settled = false;
        for _ in 0..180 {
            if sp.advance(1. / 60.) {
                settled = true;
                break;
            }
        }
        assert!(settled && (sp.value - 40.).abs() < 0.01);
    }

    #[test]
    fn duration_limit_and_absolute_position() {
        let now = Instant::now();
        let bounds = RECT {
            left: -480,
            top: 30,
            ..Default::default()
        };
        assert!(WindowMotion::begin(None, bounds, false, 0).is_none());
        let mut open = WindowMotion::begin(None, bounds, false, 300).unwrap();
        assert_eq!(open.frame(now, 1.5), (POINT { x: -480, y: 39 }, 0, false));
        assert!(!open.frame(now + ms(150), 1.5).2);
        assert_eq!(
            open.frame(now + ms(180), 1.5),
            (POINT { x: -480, y: 30 }, 255, true)
        );
        let mut close = WindowMotion::begin(None, bounds, true, 180).unwrap();
        close.frame(now, 1.5);
        assert!(!close.frame(now + ms(110), 1.5).2);
        assert_eq!(
            close.frame(now + ms(135), 1.5),
            (POINT { x: -480, y: 39 }, 0, true)
        );
        let mut close = WindowMotion::begin(None, bounds, true, 80).unwrap();
        close.frame(now, 1.5);
        assert_eq!(
            close.frame(now + ms(80), 1.5),
            (POINT { x: -480, y: 39 }, 0, true)
        );
    }

    #[test]
    fn rapid_reversal_keeps_last_frame_without_drift() {
        let now = Instant::now();
        let mut open = WindowMotion::begin(None, RECT::default(), false, 180).unwrap();
        open.frame(now, 2.);
        let first = open.frame(now + ms(30), 2.);
        let shifted = RECT {
            top: first.0.y,
            ..Default::default()
        };
        let mut close = WindowMotion::begin(Some(&open), shifted, true, 180).unwrap();
        assert_eq!(close.frame(now, 2.), first);
        let second = close.frame(now + ms(25), 2.);
        assert!(second.1 < first.1);
        let mut reopen = WindowMotion::begin(Some(&close), shifted, false, 180).unwrap();
        assert_eq!(reopen.frame(now, 2.), second);
        assert_eq!(
            reopen.frame(now + ms(150), 2.),
            (POINT::default(), 255, true)
        );
    }
}
