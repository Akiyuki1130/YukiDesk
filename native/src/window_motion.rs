//! 设置窗口沿固定的屏幕坐标移动，开关反转时从上一帧继续。
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{POINT, RECT};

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
