//! 用逻辑行统一列表、网格的绘制、滚动与命中。仅可见行请求 Shell 图标。
use std::{
    ops::Range,
    time::{Duration, Instant},
};

pub(super) const TOP: f32 = 103.;
pub(super) const COMPACT: f32 = 480.;
const MARGINS: f32 = TOP + 55.;
const LIST_ROW: f32 = 46.;
const GRID_ROW: f32 = 88.;
const PAGE_ROW: f32 = (COMPACT - MARGINS) / 4.;

// row 保留滚轮的整行（或整页）目标。只在动画期间单独记录已呈现的行位置。
struct Motion {
    from: f32,
    position: f32,
    started: Option<Instant>,
    last: Instant,
    duration: Duration,
}

pub(super) struct Viewport {
    pub scroll: bool,
    pub list: bool,
    pub height: f32,
    pub width: f32,
    row: usize,
    wheel: i32,
    motion: Option<Motion>,
}

impl Viewport {
    pub fn new(scroll: bool, list: bool) -> Self {
        Self {
            scroll,
            list,
            height: COMPACT,
            width: if scroll { 330. } else { 424. },
            row: 0,
            wheel: 0,
            motion: None,
        }
    }

    pub fn long_height(screen: f32) -> f32 {
        // 与旧版相同，文件区域占屏幕高度的 42%，工具栏和底栏另计。
        // 对齐到 8 DIP，避免缩放取整刚好跨过半行，导致可见行数跳动。
        MARGINS + ((screen * 0.42 / 8.).round() * 8.).clamp(COMPACT - MARGINS, 880.)
    }

    fn columns_at(&self, width: f32) -> usize {
        if self.list {
            1
        } else if !self.scroll {
            5
        } else if width < 310. {
            3
        } else {
            4
        }
    }

    pub fn columns(&self) -> usize {
        self.columns_at(self.width)
    }

    fn row_height(&self) -> f32 {
        if self.list {
            LIST_ROW
        } else if self.scroll {
            GRID_ROW
        } else {
            PAGE_ROW
        }
    }

    pub fn fitted_height(&self, width: f32, count: usize, limit: f32) -> f32 {
        // 目录加载或筛选后列数可能改变，此时画布仍是上一帧的宽度。
        let body = if count == 0 {
            GRID_ROW
        } else {
            count.div_ceil(self.columns_at(width)) as f32 * self.row_height()
        };
        (MARGINS + body).round().min(limit)
    }

    pub fn body_height(&self) -> f32 {
        (self.height - MARGINS).max(1.)
    }

    pub fn cell_width(&self) -> f32 {
        if self.scroll && !self.list {
            76.
        } else {
            (self.width - if self.scroll { 38. } else { 28. }) / self.columns() as f32
        }
    }
    pub fn left(&self) -> f32 {
        if self.scroll && !self.list {
            (self.width - self.columns() as f32 * self.cell_width()) * 0.5
        } else {
            14.
        }
    }

    fn rows(&self) -> usize {
        let body = self.body_height();
        let body = if self.scroll {
            (body / 8.).round() * 8.
        } else {
            body
        };
        // 宿主会把面板高度取整到物理像素，分数缩放下不足 1 DIP 的误差不能丢一行。
        let rows = (body / self.row_height()).round();
        rows.max(1.) as usize
    }

    pub fn pitch(&self) -> f32 {
        self.body_height() / self.rows() as f32
    }

    pub fn start(&self) -> usize {
        self.row * self.columns()
    }

    pub fn capacity(&self) -> usize {
        self.rows() * self.columns()
    }

    fn position(&self) -> f32 {
        self.motion.as_ref().map_or(self.row as f32, |m| m.position)
    }

    pub fn visible(&self, count: usize) -> Range<usize> {
        let top = self.position();
        let first = top.floor() as usize * self.columns();
        let end = (top.ceil() as usize + self.rows()) * self.columns();
        first.min(count)..end.min(count)
    }

    pub fn item_y(&self, index: usize) -> f32 {
        TOP + ((index / self.columns()) as f32 - self.position()) * self.pitch()
    }

    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        if x < self.left() || !(TOP..TOP + self.body_height()).contains(&y) {
            return None;
        }
        let col = ((x - self.left()) / self.cell_width()) as usize;
        let top = self.position();
        let row = top.floor() as usize + ((y - TOP) / self.pitch() + top.fract()) as usize;
        (col < self.columns()).then_some(row * self.columns() + col)
    }

    fn max_row(&self, count: usize) -> usize {
        if self.scroll {
            count.div_ceil(self.columns()).saturating_sub(self.rows())
        } else {
            count.saturating_sub(1) / self.capacity() * self.rows()
        }
    }

    pub fn reset(&mut self) {
        self.row = 0;
        self.wheel = 0;
        self.motion = None;
    }

    pub fn clamp(&mut self, count: usize) {
        let limit = self.max_row(count);
        if self.row > limit || self.position() > limit as f32 {
            self.row = self.row.min(limit);
            self.motion = None;
        }
    }

    pub fn page(&mut self, delta: isize, count: usize) {
        self.motion = None;
        self.row = self.row.saturating_add_signed(delta * self.rows() as isize);
        self.clamp(count);
    }

    pub fn wheel(&mut self, delta: i32, lines: u32, count: usize) {
        self.motion = None;
        if lines == 0 {
            self.wheel = 0;
            return;
        }
        // 图标行比文字行高。普通滚轮每格最多两行，分页视图和系统整页模式仍按页走。
        let by_row = self.scroll && lines != u32::MAX;
        let step = if by_row { lines.min(2) as i32 } else { 1 };
        // 触控板的小增量继续累积，反向整行不被上一方向的余量抵消。
        let movement = delta * step;
        if movement.unsigned_abs() >= 120 && self.wheel.signum() == movement.signum() {
            self.wheel = 0;
        }
        self.wheel -= movement;
        let advance = self.wheel / 120;
        self.wheel %= 120;
        if by_row {
            self.row = self.row.saturating_add_signed(advance as isize);
            self.clamp(count);
        } else {
            self.page(advance as isize, count);
        }
        self.clear_edge_remainder(count);
    }

    fn clear_edge_remainder(&mut self, count: usize) {
        if self.row == 0 && self.wheel < 0 || self.row == self.max_row(count) && self.wheel > 0 {
            self.wheel = 0;
        }
    }

    pub fn smooth_wheel(
        &mut self,
        delta: i32,
        lines: u32,
        count: usize,
        now: Instant,
        millis: u64,
    ) {
        let old = self.row;
        let from = self.position();
        let previous = self.motion.take();
        self.wheel(delta, lines, count);
        if millis == 0 {
            return;
        }
        if self.row == old {
            self.motion = previous;
            return;
        }
        // 反向滚动时丢掉尚未显示的同向积压，防止继续往旧方向走。
        let unit = if self.scroll && lines != u32::MAX {
            1
        } else {
            self.rows()
        };
        if self.row < old && self.row as f32 > from {
            self.row = (from.ceil() as usize)
                .div_ceil(unit)
                .saturating_mul(unit)
                .saturating_sub(old - self.row);
        } else if self.row > old && (self.row as f32) < from {
            self.row = (from as usize / unit * unit + self.row - old).min(self.max_row(count));
        }
        self.clear_edge_remainder(count);
        if from == self.row as f32 {
            return;
        }
        // 同一帧内可能收到多条触控板消息，从上一帧重定向，避免反复重置时钟而停住。
        let last = previous
            .filter(|m| m.started.is_some())
            .map_or(now, |m| m.last);
        self.motion = Some(Motion {
            from,
            position: from,
            started: Some(last),
            last,
            // 仅调整小文件夹滚动，默认 180 ms 对应 200 ms。
            duration: Duration::from_millis(millis.min(200) * 10 / 9),
        });
    }

    pub fn scrolling(&self) -> bool {
        self.motion.is_some()
    }

    pub fn pause(&mut self) {
        if let Some(m) = &mut self.motion {
            m.from = m.position;
            m.started = None;
        }
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        let Some(m) = &mut self.motion else {
            return false;
        };
        let elapsed = now.saturating_duration_since(*m.started.get_or_insert(now));
        m.last = now;
        if elapsed >= m.duration {
            self.motion = None;
            return true;
        }
        let t = elapsed.as_secs_f32() / m.duration.as_secs_f32();
        let eased = t * (1.5 - 0.5 * t * t);
        let next = m.from + (self.row as f32 - m.from) * eased;
        let changed = next != m.position;
        m.position = next;
        changed
    }

    pub fn reveal(&mut self, index: usize) {
        self.motion = None;
        let row = index / self.columns();
        if self.scroll {
            self.row = self.row.clamp((row + 1).saturating_sub(self.rows()), row);
        } else {
            self.row = row / self.rows() * self.rows();
        }
    }

    pub fn thumb(&self, count: usize) -> Option<(f32, f32)> {
        let limit = self.max_row(count);
        if !self.scroll || limit == 0 {
            return None;
        }
        let track = self.body_height();
        let h = (track * self.rows() as f32 / (self.rows() + limit) as f32).max(24.);
        Some((TOP + (track - h) * self.position() / limit as f32, h))
    }

    pub fn drag(&mut self, top: f32, count: usize) {
        if let Some((_, h)) = self.thumb(count) {
            self.motion = None;
            let fraction = ((top - TOP) / (self.body_height() - h).max(1.)).clamp(0., 1.);
            self.row = (fraction * self.max_row(count) as f32).round() as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_animates_rows_and_pages_with_one_extra_visible_row() {
        let now = Instant::now();
        let count = 347;
        for (scroll, list) in [(true, false), (true, true), (false, false), (false, true)] {
            let mut v = Viewport::new(scroll, list);
            if scroll {
                v.height = Viewport::long_height(1200.);
            }
            let step = if scroll { 2 } else { v.rows() };
            v.smooth_wheel(-120, 3, count, now, 180);
            assert_eq!(v.start(), step * v.columns());
            assert_eq!(v.visible(count), 0..v.capacity());
            assert!(v.advance(now + Duration::from_millis(60)));
            assert!(v.position() > 0. && v.position() < step as f32);
            let visible = v.visible(count);
            assert_eq!(visible.len(), v.capacity() + v.columns());
            for index in visible {
                let x = v.left() + (index % v.columns()) as f32 * v.cell_width() + 12.;
                let y = v.item_y(index);
                let inside = (y.max(TOP) + (y + v.pitch()).min(TOP + v.body_height())) / 2.;
                assert_eq!(v.item_at(x, inside), Some(index));
            }
            assert!(v.item_at(30., TOP - 1.).is_none());
            assert!(v.item_at(30., TOP + v.body_height()).is_none());
            let thumb = v.thumb(count);
            assert!(v.advance(now + Duration::from_millis(199)));
            assert!(v.scrolling());
            let done = now + Duration::from_millis(200);
            assert!(v.advance(done));
            assert!(!v.scrolling());
            assert_eq!(v.visible(count), v.start()..v.start() + v.capacity());
            if let Some((mid, _)) = thumb {
                assert!(TOP < mid && mid < v.thumb(count).unwrap().0);
            }
            // 每条 Windows 滚轮消息只携带有符号 16 位增量。分两次滚过整个列表。
            for _ in 0..2 {
                v.smooth_wheel(-24000, 3, count, done, 180);
            }
            assert!(v.advance(done + Duration::from_millis(200)));
            assert_eq!(v.visible(count).end, count);
            assert_eq!(v.row, v.max_row(count));
            if !scroll {
                assert_eq!(v.start() % v.capacity(), 0);
            }
        }
    }

    #[test]
    fn wheel_caps_system_steps_at_two_rows_and_keeps_paging() {
        for list in [false, true] {
            let mut v = Viewport::new(true, list);
            for (lines, rows) in [(1, 1), (2, 2), (3, 2), (9, 2), (100, 2)] {
                v.wheel(-120, lines, 100);
                assert_eq!(v.start(), rows * v.columns());
                v.wheel(-40, lines, 100);
                v.wheel(120, lines, 100);
                assert_eq!(v.start(), 0);
            }
            let mut paged = Viewport::new(false, list);
            paged.wheel(-120, 0, 100);
            assert_eq!(paged.start(), 0);
            paged.wheel(-120, 3, 100);
            assert_eq!(paged.start(), paged.capacity());
        }
    }

    #[test]
    fn reversing_one_row_drops_previous_direction_remainder() {
        let mut v = Viewport::new(true, false);
        v.wheel(-120, 3, 200);
        v.wheel(-40, 3, 200);
        v.wheel(60, 3, 200);
        assert_eq!(v.row, 1);

        v.reset();
        let now = Instant::now();
        v.smooth_wheel(-240, 3, 200, now, 180);
        v.smooth_wheel(80, 3, 200, now, 180);
        assert_eq!(v.row, 0);
        v.smooth_wheel(-60, 3, 200, now, 180);
        assert_eq!(v.row, 1);
    }

    #[test]
    fn precision_wheel_can_reverse_cancel_and_finish_without_motion() {
        let at = Instant::now();
        let mut v = Viewport::new(true, false);
        v.smooth_wheel(-120, 0, 200, at, 180);
        assert!(!v.scrolling());
        for _ in 0..2 {
            v.smooth_wheel(-20, 3, 200, at, 180);
            assert!(!v.scrolling());
        }
        v.smooth_wheel(-20, 3, 200, at, 180);
        assert_eq!(v.row, 1);
        assert!(v.scrolling());
        v.smooth_wheel(-240, 3, 200, at, 180);
        assert_eq!(v.row, 5);
        let first = at + Duration::from_millis(20);
        assert!(v.advance(first));
        let mid = v.position();
        assert!(mid > 0. && mid < 1.);
        v.smooth_wheel(120, 3, 200, first, 180);
        assert_eq!(v.position(), mid);
        assert!(v.advance(first + Duration::from_millis(16)));
        assert!(v.position() < mid);
        v.smooth_wheel(-120, u32::MAX, 200, first + Duration::from_millis(20), 0);
        assert_eq!(v.position(), v.rows() as f32);
        assert!(!v.scrolling());
        assert!(!v.advance(at + Duration::from_secs(1)));
        v.smooth_wheel(-120, 3, 200, at, 180);
        v.clamp(2);
        assert!(!v.scrolling());
        assert_eq!(v.visible(2), 0..2);
    }

    #[test]
    fn fit_uses_target_columns_and_only_complete_visible_rows() {
        let mut v = Viewport::new(true, false);
        v.width = 290.;
        let limit = Viewport::long_height(1080.);
        assert_eq!(v.fitted_height(330., 4, limit), MARGINS + GRID_ROW);
        assert_eq!(v.fitted_height(290., 4, limit), MARGINS + 2. * GRID_ROW);

        for (scroll, list, width, columns, pitch) in [
            (true, false, 330., 4, GRID_ROW),
            (true, true, 336., 1, LIST_ROW),
            (false, false, 424., 5, PAGE_ROW),
            (false, true, 424., 1, LIST_ROW),
        ] {
            let mut v = Viewport::new(scroll, list);
            let max = if scroll { limit } else { COMPACT };
            assert_eq!(v.fitted_height(width, 0, max), MARGINS + GRID_ROW);
            for count in 1usize..=55 {
                let height = v.fitted_height(width, count, max);
                let rows = count.div_ceil(columns);
                assert_eq!(height, (MARGINS + rows as f32 * pitch).round().min(max));
                for dpi in [0.75_f32, 1., 1.125, 1.25, 1.5, 1.75, 2.] {
                    v.width = ((width * dpi).round() / dpi).round();
                    v.height = ((height * dpi).round() / dpi).round();
                    v.clamp(count);
                    assert_eq!(v.columns(), columns);
                    if height < max {
                        assert_eq!(v.rows(), rows);
                        assert_eq!(v.start(), 0);
                        assert!(v.thumb(count).is_none());
                    } else {
                        v.reveal(count - 1);
                        assert!(v.start() < count && count <= v.start() + v.capacity());
                        assert_eq!(v.thumb(count).is_some(), scroll && count > v.capacity());
                    }
                }
            }
        }
    }

    #[test]
    fn classic_columns_and_scrolling() {
        let mut grid = Viewport::new(true, false);
        grid.height = Viewport::long_height(1080.);
        assert_eq!(grid.columns(), 4);
        assert_eq!(grid.capacity(), 20);
        assert_eq!(grid.left(), 13.);
        grid.wheel(-120, 3, 45);
        assert_eq!(grid.start(), 8);
        grid.drag(grid.height, 45);
        assert_eq!(grid.start(), 28);
        grid.width = 290.;
        grid.clamp(3);
        assert_eq!(grid.columns(), 3);
        assert_eq!(grid.start(), 0);
        assert_eq!(grid.left(), 31.);
    }

    #[test]
    fn row_count_and_thumb_remain_stable_at_fractional_scale() {
        for available in [480., 665., 820., 1080., 1440.] {
            let height = Viewport::long_height(available);
            assert!(height <= available);
            if available > 780. {
                assert!(height > COMPACT);
            }
            for scale in [0.78_f32, 1., 1.125, 1.25, 1.5, 1.75] {
                let mut v = Viewport::new(true, true);
                v.height = ((height * scale).round() / scale).round().max(COMPACT);
                assert_eq!(
                    v.capacity(),
                    ((height - MARGINS) / LIST_ROW).round() as usize
                );
                v.wheel(-120, u32::MAX, 200);
                assert_eq!(v.start(), v.capacity());
                v.drag(height, 200);
                assert_eq!(v.start() + v.capacity(), 200);
                let (y, thumb) = v.thumb(200).unwrap();
                assert!((y + thumb - (v.height - 55.)).abs() < 0.01);
                v.clamp(0);
                assert_eq!(v.start(), 0);
                assert!(v.thumb(0).is_none());
            }
        }
    }
}
