//! 顶栏和托盘共用的快捷操作卡片。打开时固定每个操作的目标，列表更新不会导致误点。
use super::*;
use crate::flyout::Motion;

const HEADER: f32 = 56.;
const ROW: f32 = 44.;
const FOOTER: f32 = 8.;

fn mouse_pressed() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(key.0 as i32) < 0 })
}

#[derive(Clone)]
enum Action {
    Open(String),
    Inbox(String),
    CreateDefaultFolder,
    ConnectFolder,
    EmptyBin,
    Settings(Option<usize>),
    ToggleBar,
    Wizard,
    DataDirectory,
    Quit,
    Awake(u64),
    Favorite(String),
    ShowFavorites,
    ShowPresets,
    ApplyPreset(String),
    ShowShelf,
    ShowClipboard,
    Module(Pill),
}

struct Entry {
    label: String,
    icon: &'static str,
    action: Action,
}

impl Entry {
    fn new(label: impl Into<String>, icon: &'static str, action: Action) -> Self {
        Self {
            label: label.into(),
            icon,
            action,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Close,
    Item(usize),
}

pub struct Sheet {
    title: String,
    icon: &'static str,
    items: Vec<Entry>,
    list: bool,
    first: usize,
    rows: usize,
    focus: Option<Hit>,
    pressed: Option<Hit>,
    wheel: i32,
    pub(super) motion: Motion,
    pending: Option<Action>,
    waiting_release: bool,
}

impl Sheet {
    fn new(title: impl Into<String>, icon: &'static str, items: Vec<Entry>, list: bool) -> Self {
        let rows = if list {
            items.len().min(9)
        } else {
            items.len().div_ceil(2)
        };
        Self {
            title: title.into(),
            icon,
            items,
            list,
            first: 0,
            rows,
            focus: None,
            pressed: None,
            wheel: 0,
            motion: Motion::default(),
            pending: None,
            waiting_release: false,
        }
    }

    fn closing(&self) -> bool {
        self.motion.closing() || self.waiting_release
    }

    pub fn for_pill(p: &Pill, hidden: bool) -> Self {
        use Action::*;
        let items = match p.id {
            "thispc" => vec![Entry::new(
                "属性",
                "\u{e946}",
                Open("ms-settings:about".into()),
            )],
            "recycle" => vec![
                Entry::new("打开回收站", "\u{e8e5}", Open(files::BIN.into())),
                Entry::new("清空回收站", "\u{e74d}", EmptyBin),
            ],
            "folders" if p.path.is_empty() => vec![
                Entry::new("新建「收件箱」", "\u{e8f4}", CreateDefaultFolder),
                Entry::new("直连文件夹", "\u{e71b}", ConnectFolder),
                Entry::new("管理小文件夹", "\u{e713}", Settings(Some(3))),
            ],
            "folders" => vec![
                Entry::new("打开文件夹", "\u{e8e5}", Open(p.path.clone())),
                Entry::new("设为收件箱", "\u{e715}", Inbox(p.path.clone())),
                Entry::new("管理小文件夹", "\u{e713}", Settings(Some(3))),
            ],
            _ => return Self::tray(hidden),
        };
        Self::new(p.title(), p.symbol(), items, false)
    }

    pub fn tray(hidden: bool) -> Self {
        use Action::*;
        Self::new(
            "YukiDesk",
            "",
            vec![
                Entry::new("打开设置", "\u{e713}", Settings(None)),
                Entry::new(
                    if hidden {
                        "显示顶栏"
                    } else {
                        "隐藏顶栏"
                    },
                    if hidden { "\u{e890}" } else { "\u{e8fd}" },
                    ToggleBar,
                ),
                Entry::new("常用项 ›", "\u{e734}", ShowFavorites),
                Entry::new("顶栏预设 ›", "\u{e81c}", ShowPresets),
                Entry::new("暂存架 (Shelf)", "\u{e8de}", ShowShelf),
                Entry::new("剪贴板历史", "\u{e77f}", ShowClipboard),
                Entry::new("设置向导", "\u{e8a5}", Wizard),
                Entry::new("打开数据目录", "\u{e838}", DataDirectory),
                Entry::new("退出", "\u{e7e8}", Quit),
            ],
            false,
        )
    }

    pub fn presets(names: Vec<String>, active: &str) -> Self {
        let mut items: Vec<Entry> = names
            .into_iter()
            .map(|name| {
                let label = if name == active {
                    format!("{name}  ·  当前")
                } else {
                    name.clone()
                };
                Entry::new(label, "\u{e81c}", Action::ApplyPreset(name))
            })
            .collect();
        items.push(Entry::new(
            "管理预设与备份",
            "\u{e713}",
            Action::Settings(Some(7)),
        ));
        Self::new("顶栏预设", "\u{e81c}", items, true)
    }

    pub fn awake() -> Self {
        Self::new(
            "保持唤醒",
            "\u{e706}",
            vec![
                Entry::new("30 分钟", "\u{e916}", Action::Awake(1800)),
                Entry::new("1 小时", "\u{e823}", Action::Awake(3600)),
                Entry::new("直到取消", "\u{e718}", Action::Awake(315_360_000)),
            ],
            true,
        )
    }

    pub fn favorites(links: Vec<(String, String)>) -> Self {
        let mut items = links
            .into_iter()
            .map(|(name, target)| Entry::new(name, "\u{e734}", Action::Favorite(target)))
            .collect::<Vec<_>>();
        items.push(Entry::new(
            "管理常用项",
            "\u{e713}",
            Action::Settings(Some(4)),
        ));
        Self::new("全部常用项", "\u{e734}", items, true)
    }

    pub fn more(overflow: &[Pill]) -> Self {
        let items = overflow
            .iter()
            .filter(|p| p.id != "spectrum")
            .map(|p| Entry::new(p.title(), p.symbol(), Action::Module(p.clone())))
            .collect();
        Self::new("全部模块", "\u{e80a}", items, true)
    }

    fn width(&self) -> f32 {
        if self.list && self.items.len() > 3 {
            320.
        } else if self.items.len() == 1 {
            208.
        } else {
            288.
        }
    }

    fn height(&self) -> f32 {
        HEADER + ROW * self.rows as f32 + FOOTER
    }

    fn visible(&self) -> std::ops::Range<usize> {
        let end = if self.list {
            self.first + self.rows
        } else {
            self.items.len()
        };
        self.first..end
    }

    // 首个主操作占整行，其余操作左右对齐。长列表单独滚动。
    fn tile(&self, i: usize, width: f32) -> (f32, f32, f32) {
        if self.list {
            return (12., HEADER + (i - self.first) as f32 * ROW, width - 24.);
        }
        let offset = self.items.len() % 2;
        if i < offset {
            return (12., HEADER, width - 24.);
        }
        let w = (width - 32.) / 2.;
        let x = 12. + ((i - offset) % 2) as f32 * (w + 8.);
        (x, HEADER + ((i + offset) / 2) as f32 * ROW, w)
    }

    fn hit(&self, x: f32, y: f32, width: f32) -> Option<Hit> {
        if (width - 44. ..width - 10.).contains(&x) && (11. ..45.).contains(&y) {
            return Some(Hit::Close);
        }
        self.visible()
            .find(|&i| {
                let (left, top, w) = self.tile(i, width);
                (left..left + w).contains(&x) && (top..top + 38.).contains(&y)
            })
            .map(Hit::Item)
    }

    pub fn draw(&self, c: &Canvas) {
        let w = c.w;
        c.tint(14., 11., 34., 34., 17., c.accent, 0.13);
        if self.icon.is_empty() {
            c.snow(31., 28., 10., c.accent);
        } else {
            c.icon(self.icon, 14., 11., 34., 34., 18., c.accent);
        }
        c.text(&self.title, 58., 7., w - 106., 42., 15., c.fg, true);
        let close_hot = self.focus == Some(Hit::Close);
        let close_down = self.pressed == Some(Hit::Close);
        if close_hot || close_down {
            c.tint(
                w - 41.,
                14.,
                28.,
                28.,
                14.,
                c.fg,
                if close_down { 0.2 } else { 0.1 },
            );
        }
        c.icon("\u{e711}", w - 44., 11., 34., 34., 12., c.sub);
        for i in self.visible() {
            let entry = &self.items[i];
            let (x, y, width) = self.tile(i, w);
            let hot = self.focus == Some(Hit::Item(i));
            let down = self.pressed == Some(Hit::Item(i));
            let primary = !self.list && i == 0 && self.items.len() % 2 == 1;
            c.tint(x, y, width, 38., 12., c.card, 0.68);
            if down {
                c.tint(x, y, width, 38., 12., c.accent, 0.34);
            } else if hot || primary {
                c.tint(
                    x,
                    y,
                    width,
                    38.,
                    12.,
                    c.accent,
                    if hot { 0.23 } else { 0.12 },
                );
            }
            let fg = if primary || hot { c.accent } else { c.fg };
            if self.list {
                c.icon(entry.icon, x + 10., y, 22., 38., 15., c.accent);
                c.text(&entry.label, x + 41., y, width - 74., 38., 13., fg, false);
                c.icon("\u{e76c}", x + width - 32., y, 22., 38., 11., c.sub);
            } else {
                let size = if primary { 14. } else { 13. };
                let label_w = (c.measure(&entry.label, size).ceil() + 3.).min(width - 36.);
                let left = x + (width - label_w - 24.) * 0.5;
                c.icon(entry.icon, left, y, 18., 38., 15., c.accent);
                c.center(&entry.label, left + 24., y, label_w, 38., size, fg, false);
            }
        }
        if self.list && self.items.len() > self.rows {
            let track = ROW * self.rows as f32 - 6.;
            let height = (track * self.rows as f32 / self.items.len() as f32).max(12.);
            let top = HEADER
                + (track - height) * self.first as f32 / (self.items.len() - self.rows) as f32;
            c.tint(w - 8., top, 3., height, 1.5, c.accent, 0.62);
        }
    }

    fn scroll(&mut self, delta: i32) {
        if !self.list {
            return;
        }
        self.wheel += delta;
        let steps = self.wheel / 120;
        self.wheel %= 120;
        self.first = self
            .first
            .saturating_add_signed(-steps as isize)
            .min(self.items.len() - self.rows);
    }

    fn navigate(&mut self, key: VIRTUAL_KEY) {
        let n = self.items.len();
        let current = match self.focus {
            Some(Hit::Item(i)) => Some(i),
            _ => None,
        };
        let step = if self.list { 1 } else { 2 };
        let to = match key {
            VK_HOME => 0,
            VK_END => n - 1,
            VK_PRIOR => current.unwrap_or(0).saturating_sub(self.rows * step),
            VK_NEXT => (current.unwrap_or(0) + self.rows * step).min(n - 1),
            VK_UP => current.map_or(n - 1, |i| i.saturating_sub(step)),
            VK_DOWN => current.map_or(0, |i| {
                if i == 0 && !self.list && n % 2 == 1 {
                    1.min(n - 1)
                } else {
                    (i + step).min(n - 1)
                }
            }),
            VK_LEFT => current.map_or(n - 1, |i| (i + n - 1) % n),
            VK_RIGHT | VK_TAB => current.map_or(0, |i| (i + 1) % n),
            _ => return,
        };
        self.focus = Some(Hit::Item(to));
        if self.list {
            self.first = self.first.min(to).max((to + 1).saturating_sub(self.rows));
        }
    }

    // 将卡片限制在弹出点所在显示器的工作区，优先在顶栏下方、托盘上方展开。
    fn place(&mut self, work: RECT, anchor: POINT, dpi: f32) -> (POINT, SIZE, f32) {
        let gap = (6. * dpi).round() as i32;
        let left = work.left + gap;
        let right = work.right - gap;
        let top = work.top + gap;
        let bottom = work.bottom - gap;
        let above = (anchor.y - gap).min(bottom) - top;
        let below = bottom - (anchor.y + gap).max(top);
        let available = above.max(below).max(1) as f32;
        let mut scale = dpi.min((right - left).max(1) as f32 / self.width());
        if self.list {
            let rows = ((available / scale - HEADER - FOOTER) / ROW)
                .floor()
                .max(1.);
            self.rows = self.rows.min(rows as usize);
        }
        scale = scale.min(available / self.height());
        let size = SIZE {
            cx: (self.width() * scale).round().max(1.) as i32,
            cy: (self.height() * scale).round().max(1.) as i32,
        };
        let y = if below >= size.cy {
            anchor.y + gap
        } else {
            anchor.y - gap - size.cy
        };
        let point = POINT {
            x: (anchor.x - size.cx / 2).clamp(left, (right - size.cx).max(left)),
            y: y.clamp(top, (bottom - size.cy).max(top)),
        };
        (point, size, scale)
    }
}

pub fn preview_pc(dpi: f32, dark: bool) -> windows_core::Result<Canvas> {
    let sheet = Sheet::for_pill(
        &Pill {
            id: "thispc",
            ..Default::default()
        },
        false,
    );
    let mut canvas = Canvas::new(
        (sheet.width() * dpi).round() as i32,
        (sheet.height() * dpi).round() as i32,
        dpi,
    )?;
    canvas.theme(dark);
    canvas.acrylic = true;
    canvas.start();
    canvas.tint(0., 0., canvas.w, canvas.h, 19., canvas.bg, 0.86);
    canvas.border(
        0.5,
        0.5,
        canvas.w - 1.,
        canvas.h - 1.,
        19.,
        canvas.fg,
        0.13,
        1.,
    );
    sheet.draw(&canvas);
    canvas.end()?;
    Ok(canvas)
}

impl App {
    pub(super) fn show_quick(&mut self, mut sheet: Sheet, source: Option<Pill>) {
        if sheet.items.is_empty() {
            return;
        }
        // 必须同步立即关闭既有悬停面板并清空 panel_closing，避免旧面板的 110ms 退场动画
        // 紧接着把刚复用 self.panel 弹出的右键菜单淡出并隐藏（导致右键菜单秒消失）。
        self.close_panel_immediate();
        let (anchor_screen, anchor_dpi, anchor_h) = if self.panel_screen != self.screen
            && let Some(sb) = self
                .multi
                .bars
                .iter()
                .find(|b| b.screen == self.panel_screen)
        {
            (sb.screen, sb.canvas.dpi, sb.canvas.dib.size.cy)
        } else {
            (self.screen, self.canvas.dpi, self.canvas.dib.size.cy)
        };
        let anchor = source
            .as_ref()
            .filter(|p| p.width > 0.)
            .map_or_else(os::cursor, |p| POINT {
                x: anchor_screen.left + ((p.x + p.width * 0.5) * anchor_dpi).round() as i32,
                y: anchor_screen.top + anchor_h,
            });
        let (work, dpi) = self.menu_screen(anchor);
        let (point, size, scale) = sheet.place(work, anchor, dpi);
        let Ok(mut c) = Canvas::new(size.cx, size.cy, scale).map_err(log) else {
            return;
        };
        c.acrylic = true;
        apply_canvas_theme(&mut c, &self.s);
        self.pg.reopen();
        self.pg.sample(self.panel, point, &c, &self.s, true);
        self.point = point;
        self.popup = Some(c);
        sheet.motion = Motion::new(self.s.num("AnimationDurationMs"), point.y < anchor.y);
        self.quick = Some(sheet);
        self.open_time = Instant::now();
        self.draw_panel();
        if self.quick.is_none() {
            return;
        }
        unsafe {
            if !self.store.isolated || IsWindowVisible(self.bar).as_bool() {
                // 仅在同步显示与获取焦点/捕获期间屏蔽重入焦点抖动，展示完毕立刻恢复正常失焦关闭。
                self.showing_quick = true;
                let _ = ShowWindow(self.panel, SW_SHOW);
                let _ = SetForegroundWindow(self.panel);
                let _ = SetFocus(Some(self.panel));
                let _ = SetCapture(self.panel);
                self.showing_quick = false;
            }
        }
        self.schedule();
    }

    pub(super) fn dismiss_quick(&mut self) {
        let Some(sheet) = &mut self.quick else {
            self.close_panel();
            return;
        };
        if sheet.closing() {
            return;
        }
        sheet.pressed = None;
        if sheet.motion.close(self.s.num("AnimationDurationMs")) {
            self.animating = true;
            self.panel_dirty = false;
        } else {
            self.finish_quick();
        }
        self.schedule();
    }

    fn finish_quick(&mut self) {
        let action = self.quick.as_mut().and_then(|sheet| sheet.pending.take());
        // 先解除捕获并同步隐藏卡片，再允许命令打开设置或复用同一个面板窗口。
        self.close_panel_immediate();
        if let Some(action) = action {
            self.run_quick(action);
        }
    }

    pub(super) fn poll_quick(&mut self) {
        if let Some(sheet) = &mut self.quick
            && sheet.closing()
        {
            // 在卡片外长按时，等同一次点击抬起再释放捕获，避免触发下方的顶栏按钮。
            let held = unsafe { GetCapture() == self.panel } && mouse_pressed();
            if sheet.waiting_release {
                if !held {
                    self.finish_quick();
                }
                return;
            }
            // 收起时直接提交最后一帧，保持文字与取景不变。
            if let Some(c) = &self.popup {
                let (point, alpha, done) = sheet.motion.frame(Instant::now(), self.point, c.dpi);
                if done && held && sheet.pending.is_none() {
                    sheet.waiting_release = true;
                    self.animating = false;
                    self.panel_dirty = false;
                }
                if !done || sheet.waiting_release {
                    match c.reposition(self.panel, point, alpha) {
                        Ok(()) => return,
                        Err(e) => log(e),
                    }
                }
            }
            self.finish_quick();
            return;
        }
        // 个别窗口取不到前台鼠标捕获，仍需在点击其他窗口时收起。
        if unsafe { GetCapture() != self.panel }
            && !os::contains(os::bounds(self.panel), os::cursor())
            && mouse_pressed()
        {
            self.dismiss_quick();
            return;
        }
        let changed = self
            .popup
            .as_ref()
            .is_some_and(|c| self.pg.sample(self.panel, self.point, c, &self.s, true));
        if self.animating || self.panel_dirty || changed {
            self.draw_panel();
        }
    }

    pub(super) fn quick_event(&mut self, msg: u32, w: WPARAM) -> bool {
        if self.quick.as_ref().is_some_and(Sheet::closing) {
            if matches!(
                msg,
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_CAPTURECHANGED
            ) && self
                .quick
                .as_ref()
                .is_some_and(|sheet| sheet.waiting_release)
            {
                self.finish_quick();
                self.schedule();
                return true;
            }
            return matches!(msg, WM_MOUSEFIRST..=WM_MOUSELAST | WM_KEYFIRST..=WM_KEYLAST
                | WM_CANCELMODE | WM_CAPTURECHANGED | WM_KILLFOCUS);
        }
        if matches!(
            msg,
            WM_KILLFOCUS | WM_CAPTURECHANGED | WM_CANCELMODE | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        ) || msg == WM_ACTIVATE && w.0 & 0xffff == WA_INACTIVE as usize
        {
            if self.showing_quick
                && matches!(msg, WM_KILLFOCUS | WM_CAPTURECHANGED | WM_ACTIVATE)
            {
                return true;
            }
            if msg == WM_CAPTURECHANGED && unsafe { GetCapture() == self.panel } {
                return true;
            }
            self.dismiss_quick();
            return true;
        }
        if !matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_LBUTTONDBLCLK
                | WM_MOUSEMOVE
                | WM_MOUSEWHEEL
                | WM_KEYDOWN
        ) {
            return false;
        }
        let (Some(sheet), Some(c)) = (&mut self.quick, &self.popup) else {
            return false;
        };
        let (x, y) = pos(self.panel, c.dpi);
        let mut chosen = None;
        match msg {
            WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
                VK_ESCAPE => chosen = Some(Hit::Close),
                VK_RETURN | VK_SPACE => {
                    chosen = Some(sheet.focus.unwrap_or(Hit::Item(sheet.first)))
                }
                key => sheet.navigate(key),
            },
            WM_MOUSEWHEEL => {
                sheet.scroll((w.0 >> 16) as i16 as i32);
                sheet.focus = sheet.hit(x, y, c.w);
            }
            WM_MOUSEMOVE => {
                let hover = sheet.hit(x, y, c.w);
                if sheet.focus == hover {
                    return true;
                }
                sheet.focus = hover;
            }
            WM_LBUTTONUP => {
                chosen = sheet
                    .pressed
                    .take()
                    .filter(|hit| Some(*hit) == sheet.hit(x, y, c.w));
            }
            _ => {
                sheet.pressed = sheet.hit(x, y, c.w);
                if !(0. ..c.w).contains(&x) || !(0. ..c.h).contains(&y) {
                    chosen = Some(Hit::Close);
                }
            }
        }
        if let Some(hit) = chosen {
            sheet.pending = match hit {
                Hit::Close => None,
                Hit::Item(i) => Some(sheet.items[i].action.clone()),
            };
            self.dismiss_quick();
        } else {
            self.panel_dirty = true;
            self.schedule();
        }
        true
    }

    fn run_quick(&mut self, action: Action) {
        match action {
            Action::Open(path) => {
                self.open_target(path, false);
            }
            Action::Inbox(path) => {
                crate::manage::inbox(&mut self.store.s, &path);
                self.changed(true);
            }
            Action::CreateDefaultFolder => {
                let missing = !std::path::Path::new(self.s.str("StorageRoot")).is_dir();
                self.create_default_folder(missing);
            }
            Action::ConnectFolder => self.connect_folder_now(),
            Action::EmptyBin => files::empty_bin(self.bar),
            Action::Settings(page) => {
                self.show_settings(false);
                if let Some(page) = page {
                    self.action(&format!("page:{page}"))
                }
            }
            Action::ToggleBar => {
                let next_show = self.hidden;
                self.user_hidden = !next_show;
                self.show_bar(next_show);
            }
            Action::Wizard => self.show_settings(true),
            Action::DataDirectory => {
                let _ = self.open_target(self.store.dir.to_string_lossy().into_owned(), false);
            }
            Action::Quit => unsafe { PostQuitMessage(0) },
            Action::Awake(seconds) => {
                if os::awake(true) {
                    self.awake = Some(Instant::now() + Duration::from_secs(seconds));
                }
            }
            Action::Favorite(path) => self.launch(&path),
            Action::ShowFavorites => {
                let sheet = Sheet::favorites(self.links());
                self.show_quick(sheet, None);
            }
            Action::ShowPresets => {
                let names = self
                    .store
                    .s
                    .items("DesktopPresets")
                    .iter()
                    .map(|v| v.str("Name").to_owned())
                    .filter(|n| !n.is_empty())
                    .collect();
                let sheet = Sheet::presets(names, &self.scene);
                self.show_quick(sheet, None);
            }
            Action::ApplyPreset(name) => {
                if let Some(p) = self
                    .store
                    .s
                    .items("DesktopPresets")
                    .iter()
                    .find(|v| v.str("Name") == name)
                    .cloned()
                {
                    config::apply(&mut self.store.s, &p["Values"]);
                    self.changed(true);
                }
            }
            Action::ShowShelf => {
                self.panel_screen = self.screen;
                self.show_panel(Pill {
                    id: "shelf",
                    name: "暂存架".into(),
                    ..Default::default()
                });
            }
            Action::ShowClipboard => {
                self.prev_foreground = Self::external_foreground();
                self.panel_screen = self.screen;
                self.show_panel(Pill {
                    id: "clipboard",
                    name: "剪贴板历史".into(),
                    ..Default::default()
                });
            }
            Action::Module(pill) => self.activate(pill),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_require_a_separate_hit() {
        let pc = Sheet::for_pill(
            &Pill {
                id: "thispc",
                ..Default::default()
            },
            false,
        );
        assert_eq!(pc.hit(85., 26., pc.width()), None);
        assert_eq!(pc.hit(85., 75., pc.width()), Some(Hit::Item(0)));
        assert!(matches!(&pc.items[0].action, Action::Open(uri) if uri == "ms-settings:about"));
        let tray = Sheet::tray(true);
        assert_eq!(tray.items[1].label, "显示顶栏");
        for i in tray.visible() {
            let (left, top, w) = tray.tile(i, tray.width());
            assert_eq!(
                tray.hit(left + w / 2., top + 19., tray.width()),
                Some(Hit::Item(i))
            );
        }
    }

    #[test]
    fn long_list_stays_in_work_area_and_selects_last_item() {
        let mut sheet = Sheet::favorites(
            (0..35)
                .map(|i| (i.to_string(), format!("D:/{i}")))
                .collect(),
        );
        let work = RECT {
            left: -1600,
            top: -300,
            right: 0,
            bottom: 600,
        };
        let (p, size, _) = sheet.place(work, POINT { x: -4, y: 625 }, 2.);
        assert!(p.x >= work.left && p.y >= work.top);
        assert!(p.x + size.cx <= work.right && p.y + size.cy <= work.bottom);
        assert!(sheet.rows < sheet.items.len());
        sheet.scroll(-240);
        assert_eq!(sheet.first, 2);
        sheet.navigate(VK_END);
        assert_eq!(sheet.focus, Some(Hit::Item(35)));
        assert_eq!(sheet.visible().last(), Some(35));
        let (_, top, _) = sheet.tile(35, sheet.width());
        assert_eq!(sheet.hit(60., top + 20., sheet.width()), sheet.focus);
        sheet.navigate(VK_HOME);
        assert_eq!(sheet.first, 0);
    }

    #[test]
    fn empty_folders_quick_sheet_offers_create_connect_and_settings() {
        let sheet = Sheet::for_pill(
            &Pill {
                id: "folders",
                name: "小文件夹".into(),
                ..Default::default()
            },
            false,
        );
        assert_eq!(sheet.items.len(), 3);
        assert!(matches!(sheet.items[0].action, Action::CreateDefaultFolder));
        assert!(matches!(sheet.items[1].action, Action::ConnectFolder));
        assert!(matches!(sheet.items[2].action, Action::Settings(Some(3))));
    }
}
