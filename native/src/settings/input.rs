//! 分层窗口无法直接用系统的反色光标。系统插入点供输入法定位，画布负责显示光标。
use super::{Canvas, Settings};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{
        Input::{Ime::*, KeyboardAndMouse::*},
        WindowsAndMessaging::*,
    },
};

#[derive(Default)]
pub(super) struct TextInput {
    pos: usize,
    anchor: usize,
    scroll: f32,
    blink: Option<Instant>,
    blink_period: Duration,
    visible: bool,
    caret: Option<(POINT, i32)>,
    system_height: Option<i32>,
    ime_at: Option<POINT>,
    pending: Option<u16>,
    composing: bool,
}
fn before(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}
fn after(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |ch| i + ch.len_utf8())
}
impl TextInput {
    fn restart(&mut self) {
        if self.blink_period.is_zero() {
            let ms = unsafe { GetCaretBlinkTime() };
            self.blink_period = Duration::from_millis(if ms == 0 { 530 } else { ms.into() });
        }
        self.blink = Some(Instant::now());
        self.visible = true;
    }
    pub(super) fn blink_due(&self) -> bool {
        self.blink.is_some_and(|t| t.elapsed() >= self.blink_period)
    }
    pub(super) fn focus(&mut self, len: usize, select: bool) {
        self.pos = len;
        self.anchor = if select { 0 } else { len };
        self.scroll = 0.;
        self.pending = None;
        self.restart()
    }
    pub(super) fn reset(&mut self) {
        self.detach();
        *self = Self::default();
    }
    fn detach(&mut self) {
        if self.system_height.take().is_some() {
            unsafe {
                let _ = DestroyCaret();
            }
        }
        self.pending = None;
        self.composing = false;
        self.ime_at = None;
        self.visible = false;
        self.blink = None;
    }
    fn sync(&mut self, hwnd: HWND, force: bool) {
        let Some((point, h)) = self.caret else { return };
        unsafe {
            if GetFocus() != hwnd {
                return;
            }
            if self.system_height != Some(h) && CreateCaret(hwnd, None, 1, h).is_ok() {
                self.system_height = Some(h)
            }
            let _ = SetCaretPos(point.x, point.y);
            if !force && self.ime_at == Some(point) {
                return;
            }
            let ctx = ImmGetContext(hwnd);
            if !ctx.is_invalid() {
                Self::position_ime(ctx, point, h);
                self.ime_at = Some(point);
                let _ = ImmReleaseContext(hwnd, ctx);
            }
        }
    }
    fn position_ime(ctx: HIMC, point: POINT, h: i32) {
        unsafe {
            let _ = ImmSetCompositionWindow(
                ctx,
                &COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: point,
                    ..Default::default()
                },
            );
            let _ = ImmSetCandidateWindow(
                ctx,
                &CANDIDATEFORM {
                    dwIndex: 0,
                    dwStyle: CFS_EXCLUDE,
                    ptCurrentPos: point,
                    rcArea: RECT {
                        left: point.x,
                        top: point.y,
                        right: point.x + 2,
                        bottom: point.y + h + 3,
                    },
                },
            );
        }
    }
    fn clamp(&mut self, s: &str) {
        if !s.is_char_boundary(self.pos) || !s.is_char_boundary(self.anchor) {
            self.anchor = s.len();
            self.pos = s.len()
        }
    }
    fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.pos)..self.anchor.max(self.pos)
    }
    fn write(&mut self, s: &mut String, insert: &str) {
        self.clamp(s);
        let range = self.range();
        let mut n = (4096usize.saturating_sub(s.len() - range.len())).min(insert.len());
        while !insert.is_char_boundary(n) {
            n -= 1
        }
        self.pos = range.start + n;
        self.anchor = self.pos;
        s.replace_range(range, &insert[..n]);
        self.restart();
    }
    fn key(&mut self, s: &mut String, v: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        self.clamp(s);
        match v {
            VK_A if ctrl => {
                self.anchor = 0;
                self.pos = s.len();
            }
            VK_LEFT | VK_RIGHT | VK_HOME | VK_END => {
                let selected = self.pos != self.anchor && !shift;
                self.pos = match v {
                    VK_HOME => 0,
                    VK_END => s.len(),
                    VK_LEFT if selected => self.range().start,
                    VK_RIGHT if selected => self.range().end,
                    VK_LEFT => before(s, self.pos),
                    _ => after(s, self.pos),
                };
                if !shift {
                    self.anchor = self.pos
                }
            }
            VK_BACK | VK_DELETE => {
                if self.pos == self.anchor {
                    self.anchor = if v == VK_BACK {
                        before(s, self.pos)
                    } else {
                        after(s, self.pos)
                    }
                }
                self.write(s, "");
            }
            _ => return false,
        }
        self.restart();
        true
    }
    fn click(&mut self, c: &Canvas, s: &str, x: f32, size: f32) {
        let offset = x + self.scroll;
        let points: Vec<_> = s
            .char_indices()
            .map(|(idx, _)| idx)
            .chain([s.len()])
            .collect();
        let rank = points.partition_point(|&idx| c.measure(&s[..idx], size) < offset);
        let mut at = rank.min(points.len() - 1);
        if at > 0
            && offset * 2.
                < c.measure(&s[..points[at - 1]], size) + c.measure(&s[..points[at]], size)
        {
            at -= 1
        }
        self.pos = points[at];
        self.anchor = self.pos;
        self.restart()
    }
    pub(super) fn draw(&mut self, c: &Canvas, s: &str, area: [f32; 4], size: f32) {
        self.clamp(s);
        let [x, y, w, h] = area;
        let advance = c.measure(&s[..self.pos], size);
        let total = c.measure(s, size);
        let max = (total - w + 3.).max(0.);
        self.scroll = self
            .scroll
            .min(max)
            .max(advance - w + 3.)
            .min(advance)
            .max(0.);
        let left = x - self.scroll;
        let px = left + advance;
        let py = y + (h - size - 4.) * 0.5;
        c.clip(x, y, w, h);
        if self.anchor != self.pos {
            let other = left + c.measure(&s[..self.anchor], size);
            c.tint(
                px.min(other),
                py - 1.,
                (px - other).abs(),
                size + 6.,
                2.,
                c.accent,
                0.26,
            )
        }
        if s.is_empty() && size == 13. {
            c.text("输入关键词…", x + 4., y, w - 4., h, size, c.sub, false)
        } else {
            c.text(s, left, y, total.ceil() + 5., h, size, c.fg, false)
        }
        if self.blink_due() {
            self.blink = Some(Instant::now());
            self.visible = !self.visible
        }
        if self.visible {
            c.fill(px, py, 1.45, size + 4., 0.7, c.accent);
        }
        c.unclip();
        self.caret = Some((
            POINT {
                x: (px * c.dpi).round() as i32,
                y: (py * c.dpi).round() as i32,
            },
            ((size + 4.) * c.dpi).round() as i32,
        ));
    }
}
impl Settings {
    pub fn typing(&self) -> bool {
        (self.search || self.editor.is_some()) && !self.keys
    }
    pub fn composing(&self) -> bool {
        self.input.composing
    }
    pub fn focus_search(&mut self) {
        self.search = true;
        self.input.focus(self.query.len(), true);
    }
    pub fn focus_changed(&mut self, on: bool) {
        if on {
            self.input.restart()
        } else {
            self.input.detach()
        }
    }
    pub fn click_text(&mut self, c: &Canvas, x: f32) {
        if let Some(e) = &self.editor {
            self.input.click(c, &e.value, x - c.w * 0.5 + 202., 14.)
        } else {
            if !self.search {
                self.focus_search()
            }
            self.input.click(c, &self.query, x - 49., 13.)
        }
    }
    pub fn sync_input(&mut self, hwnd: HWND, force: bool) {
        if self.typing() {
            self.input.sync(hwnd, force)
        } else if self.picker.is_some() {
            self.input.detach()
        } else {
            self.input.reset()
        }
    }
    pub fn ime(&mut self, hwnd: HWND, msg: u32, w: usize) {
        if !self.typing() {
            return;
        }
        match msg {
            WM_IME_ENDCOMPOSITION => self.input.composing = false,
            WM_IME_STARTCOMPOSITION => {
                self.input.composing = true;
                self.input.sync(hwnd, true)
            }
            WM_IME_NOTIFY
                if w == IMN_OPENCANDIDATE as usize || w == IMN_CHANGECANDIDATE as usize =>
            {
                self.input.sync(hwnd, true)
            }
            _ => (),
        }
    }
    pub fn input_key(&mut self, v: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        if let Some(e) = &mut self.editor {
            self.input.key(&mut e.value, v, ctrl, shift)
        } else if self.search && self.input.key(&mut self.query, v, ctrl, shift) {
            if matches!(v, VK_BACK | VK_DELETE) {
                self.scroll = 0.;
                self.index = 0;
            }
            true
        } else {
            false
        }
    }
    pub fn selected_text(&mut self) -> Option<String> {
        let text = if let Some(e) = &self.editor {
            &e.value
        } else if self.search {
            &self.query
        } else {
            return None;
        };
        self.input.clamp(text);
        let range = self.input.range();
        (!range.is_empty()).then(|| text[range].to_owned())
    }
    pub fn cut_selected(&mut self) -> Option<String> {
        let cut = self.selected_text()?;
        self.insert("");
        Some(cut)
    }
    pub fn insert(&mut self, s: &str) {
        if let Some(e) = &mut self.editor {
            self.input.write(&mut e.value, s)
        } else if self.search {
            self.scroll = 0.;
            self.index = 0;
            self.input.write(&mut self.query, s)
        }
    }
    pub fn character(&mut self, unit: u16) -> bool {
        let value = match unit {
            0xd800..=0xdbff => {
                self.input.pending = Some(unit);
                return false;
            }
            0xdc00..=0xdfff => {
                let Some(high) = self.input.pending.take() else {
                    return false;
                };
                0x10000 + (((high - 0xd800) as u32) << 10) + (unit - 0xdc00) as u32
            }
            n => {
                self.input.pending = None;
                n as u32
            }
        };
        if let Some(ch) = char::from_u32(value)
            && !ch.is_control()
        {
            self.insert(ch.encode_utf8(&mut [0; 4]));
            true
        } else {
            false
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn high_dpi_caret_stays_visible_and_anchors_candidate_window() {
        let c = Canvas::new(600, 250, 2.).unwrap();
        let mut input = TextInput::default();
        let text = "性能监测设置时钟音频小文件夹";
        input.focus(text.len(), false);
        c.start();
        input.draw(&c, text, [49., 76., 125., 37.], 13.);
        c.end().unwrap();
        let (p, h) = input.caret.unwrap();
        assert!(input.scroll > 0.);
        assert!((340..=348).contains(&p.x));
        assert_eq!(p.y, 172);
        assert_eq!(h, 34);
        let alpha = c.dib.bytes()[4 * ((p.y as usize + 3) * 600 + p.x as usize) + 3];
        assert_ne!(alpha, 0);
        unsafe {
            // 独立的 IMM 上下文，不触碰用户当前的输入框和焦点。
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE,
                windows::core::w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                600,
                250,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let ctx = ImmGetContext(hwnd);
            if ctx.is_invalid() {
                let _ = DestroyWindow(hwnd);
                eprintln!("此 Windows 会话无 IMM 上下文，仅核对绘制和光标坐标");
                return;
            }
            TextInput::position_ime(ctx, p, h);
            let mut comp = COMPOSITIONFORM::default();
            let mut cand = CANDIDATEFORM::default();
            let got_comp = ImmGetCompositionWindow(ctx, &mut comp).as_bool();
            let got_cand = ImmGetCandidateWindow(ctx, 0, &mut cand).as_bool();
            let _ = ImmReleaseContext(hwnd, ctx);
            let _ = DestroyWindow(hwnd);
            assert!(
                got_comp && got_cand,
                "comp {got_comp}, candidate {got_cand}"
            );
            assert_eq!(comp.ptCurrentPos, p);
            assert_eq!(cand.ptCurrentPos, p);
            assert_eq!(cand.rcArea.bottom, p.y + h + 3);
        }
    }
    #[test]
    fn search_handles_chinese_and_utf16_pairs() {
        let mut s = Settings::default();
        s.focus_search();
        s.insert("雪花");
        s.input_key(VK_LEFT, false, false);
        assert!(!s.character(0xd83d));
        assert!(s.character(0xde00));
        assert_eq!(s.query, "雪😀花");
        s.input_key(VK_BACK, false, false);
        assert_eq!(s.query, "雪花");
        s.input_key(VK_DELETE, false, false);
        assert_eq!(s.query, "雪");
        s.input_key(VK_A, true, false);
        s.insert("温度");
        assert_eq!(s.query, "温度");
    }
    #[test]
    fn selection_preserves_multibyte_boundaries() {
        let mut s = Settings::default();
        s.edit("test", "编辑", "123");
        s.insert("文件夹");
        s.input_key(VK_LEFT, false, true);
        s.insert("名");
        assert_eq!(s.editor.unwrap().value, "文件名");
    }
    #[test]
    fn copy_and_cut_selection_work_on_utf8() {
        let mut s = Settings::default();
        s.edit("test", "编辑", "雪花桌面");
        s.input_key(VK_END, false, false);
        s.input_key(VK_LEFT, false, true);
        s.input_key(VK_LEFT, false, true);
        assert_eq!(s.selected_text().as_deref(), Some("桌面"));
        assert_eq!(s.cut_selected().as_deref(), Some("桌面"));
        assert_eq!(s.editor.unwrap().value, "雪花");
    }
}
