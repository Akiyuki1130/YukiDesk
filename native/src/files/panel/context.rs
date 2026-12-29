//! 文件操作卡片使用独立画布，锚点保留在文件面板坐标系中。
use super::*;

const INSET: f32 = 10.;
const WIDTH: f32 = 246.;
const PAD: f32 = 8.;
const PAGE: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Close,
    Open,
    Browse,
    Reveal,
    Preview,
    Pin,
    Favorite,
    Shelf,
    Copy,
    Cut,
    Paste,
    Rename,
    Delete,
    Restore,
    Empty,
    Refresh,
    SelectAll,
    Deselect,
    Properties,
    More,
    Back,
    Kind(usize),
    Days(u64),
    Sort(&'static str),
    Shell(u32),
    Prev,
    Next,
}
use Action::*;

struct Button {
    action: Action,
    rect: (f32, f32, f32, f32),
    label: String,
    icon: &'static str,
    selected: bool,
}

type Tool = (Action, &'static str, &'static str);
const COPY: Tool = (Copy, "复制", "\u{e8c8}");
const CUT: Tool = (Cut, "剪切", "\u{e8c6}");
const PASTE: Tool = (Paste, "粘贴", "\u{e77f}");
const RENAME: Tool = (Rename, "重命名", "\u{e8ac}");
const DELETE: Tool = (Delete, "删除", "\u{e74d}");

#[derive(Default)]
struct Capture(HWND);
impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            if !self.0.0.is_null() && GetCapture() == self.0 {
                let _ = ReleaseCapture();
            }
        }
    }
}

pub(super) struct Menu {
    index: Option<usize>,
    title: String,
    icon: &'static str,
    anchor: (f32, f32),
    presented: bool,
    pending: Option<Action>,
    height: f32,
    buttons: Vec<Button>,
    lines: Vec<f32>,
    hot: Option<usize>,
    down: Option<usize>,
    capture: Capture,
    extensions: Option<shell::ShellCommands>,
    labels: Vec<(u32, String)>,
    page: usize,
}

impl Menu {
    fn new(title: &str, icon: &'static str, index: Option<usize>, anchor: (f32, f32)) -> Self {
        Self {
            index,
            title: title.into(),
            icon,
            anchor,
            presented: false,
            pending: None,
            height: 42.,
            buttons: vec![],
            lines: vec![],
            hot: None,
            down: None,
            capture: Capture::default(),
            extensions: None,
            labels: vec![],
            page: 0,
        }
    }
    fn row(&mut self, action: Action, label: &str, icon: &'static str) {
        self.buttons.push(Button {
            action,
            rect: (PAD, self.height, WIDTH - 2. * PAD, 34.),
            label: label.into(),
            icon,
            selected: false,
        });
        self.height += 34.;
    }
    fn separator(&mut self) {
        self.lines.push(self.height + 4.);
        self.height += 9.;
    }
    fn tools(&mut self, tools: &[Tool]) {
        let width = (WIDTH - 2. * PAD) / tools.len() as f32;
        for (i, &(action, label, icon)) in tools.iter().enumerate() {
            self.buttons.push(Button {
                action,
                rect: (PAD + i as f32 * width, self.height, width, 51.),
                label: label.into(),
                icon,
                selected: false,
            })
        }
        self.height += 51.;
        self.separator();
    }
    fn options(
        &mut self,
        options: impl Iterator<Item = (Action, &'static str)>,
        selected: Action,
        columns: usize,
    ) {
        let width = (WIDTH - 2. * PAD) / columns as f32;
        let top = self.height;
        for (i, (action, label)) in options.enumerate() {
            let y = top + (i / columns) as f32 * 34.;
            self.buttons.push(Button {
                action,
                rect: (PAD + (i % columns) as f32 * width, y, width, 34.),
                label: label.into(),
                icon: if selected == action { "\u{e73e}" } else { "" },
                selected: selected == action,
            });
            self.height = y + 34.;
        }
    }
    fn extensions(&mut self, page: usize, bin: bool) {
        self.title = "更多选项".into();
        self.icon = "\u{e712}";
        self.page = page;
        self.height = 42.;
        self.hot = None;
        self.down = None;
        self.lines.clear();
        self.buttons.clear();
        self.row(Back, "返回", "\u{e72b}");
        self.separator();
        if self.index.is_some() && !bin {
            self.row(Reveal, "在资源管理器中显示", "\u{e8a7}");
        } else {
            self.row(
                Browse,
                if bin {
                    "打开回收站"
                } else {
                    "打开所在文件夹"
                },
                "\u{e838}",
            );
        }
        let start = page * PAGE;
        for i in start..(start + PAGE).min(self.labels.len()) {
            let (id, name) = self.labels[i].clone();
            self.row(Shell(id), &name, "\u{e8a9}");
        }
        if self.labels.len() > PAGE {
            self.separator();
            for (i, (action, icon)) in [(Prev, "\u{e76b}"), (Next, "\u{e76c}")]
                .into_iter()
                .enumerate()
            {
                if (i == 0 && page > 0) || (i == 1 && start + PAGE < self.labels.len()) {
                    self.buttons.push(Button {
                        action,
                        rect: (
                            PAD + (WIDTH - 2. * PAD - 38.) * i as f32,
                            self.height,
                            38.,
                            32.,
                        ),
                        label: String::new(),
                        icon,
                        selected: false,
                    });
                }
            }
            self.height += 32.;
        }
    }
    fn place(&mut self) {
        self.buttons.push(Button {
            action: Close,
            rect: (WIDTH - 38., 8., 28., 28.),
            label: String::new(),
            icon: "\u{e711}",
            selected: false,
        });
        self.presented = false;
    }
    pub(super) fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let (x, y) = (x - INSET, y - INSET);
        self.buttons.iter().position(|b| {
            let (l, t, w, h) = b.rect;
            x >= l && x < l + w && y >= t && y < t + h
        })
    }
    pub(super) fn changed(&self, x: f32, y: f32) -> bool {
        self.hot != self.hit(x, y)
    }
    pub(super) fn draw(&self, c: &Canvas) {
        let (left, top) = (INSET, INSET);
        let h = self.height + PAD;
        for spread in [8., 6., 4., 2.] {
            c.tint(
                left - spread,
                top + 2. - spread,
                WIDTH + spread * 2.,
                h + spread * 2.,
                16. + spread,
                0x100c13,
                0.045,
            );
        }
        c.tint(
            left,
            top,
            WIDTH,
            h,
            16.,
            crate::draw::mix(c.card, c.bg, 0.38),
            0.985,
        );
        c.border(
            left + 0.5,
            top + 0.5,
            WIDTH - 1.,
            h - 1.,
            15.5,
            c.fg,
            0.13,
            1.,
        );
        c.tint(left + 12., top + 8., 28., 28., 14., c.accent, 0.13);
        c.icon(self.icon, left + 12., top + 8., 28., 28., 15., c.accent);
        c.text(
            &self.title,
            left + 48.,
            top + 4.,
            WIDTH - 91.,
            36.,
            13.,
            c.fg,
            true,
        );
        for y in &self.lines {
            c.tint(left + 15., top + y, WIDTH - 30., 1., 0., c.fg, 0.1);
        }
        for (i, b) in self.buttons.iter().enumerate() {
            let (x, y, w, h) = b.rect;
            let (x, y) = (left + x, top + y);
            let hot = self.hot == Some(i);
            if b.action == Close {
                if hot {
                    c.tint(x, y, w, h, 14., c.fg, 0.09);
                }
                c.icon(b.icon, x, y, w, h, 12., c.sub);
                continue;
            }
            let danger = matches!(b.action, Delete | Empty);
            let highlight = if danger {
                if c.bg == 0x1d1d21 { 0xff9998 } else { 0xb72830 }
            } else {
                c.accent
            };
            let color = if hot || danger || b.selected {
                highlight
            } else {
                c.fg
            };
            if h > 40. {
                c.tint(x + 1., y + 1., w - 2., h - 2., 10., c.fg, 0.046);
            }
            if hot || b.selected || b.action == Open {
                c.tint(
                    x + 1.,
                    y + 1.,
                    w - 2.,
                    h - 2.,
                    9.,
                    highlight,
                    if hot {
                        if self.down == Some(i) { 0.23 } else { 0.17 }
                    } else {
                        0.11
                    },
                );
            }
            if h > 40. {
                c.icon(b.icon, x, y + 4., w, 23., 16., color);
                c.center(&b.label, x, y + 25., w, 21., 11.5, color, false);
            } else if b.label.is_empty() {
                c.icon(b.icon, x, y, w, h, 13., color);
            } else if matches!(b.action, Kind(_) | Days(_)) {
                if b.selected {
                    c.icon(b.icon, x + 3., y, 22., h, 12., color);
                }
                c.text(&b.label, x + 25., y, w - 30., h, 12.5, color, b.selected);
            } else {
                c.icon(b.icon, x + 4., y, 29., h, 14., highlight);
                let arrow = b.action == More;
                c.text(
                    &b.label,
                    x + 37.,
                    y,
                    w - if arrow { 70. } else { 47. },
                    h,
                    13.,
                    color,
                    b.selected,
                );
                if arrow {
                    c.icon("\u{e76c}", x + w - 30., y, 23., h, 11., c.sub);
                }
            }
        }
        if self.labels.len() > PAGE {
            c.center(
                &format!("{} / {}", self.page + 1, self.labels.len().div_ceil(PAGE)),
                left + 50.,
                top + self.height - 32.,
                WIDTH - 100.,
                32.,
                12.,
                c.sub,
                false,
            );
        }
    }
}

impl Panel {
    fn show_menu(&mut self, mut menu: Menu) {
        self.down = None;
        self.thumb_grab = None;
        self.typing = false;
        self.replace_text = false;
        menu.place();
        unsafe {
            // 仅交互窗口捕获鼠标。离屏快照和单测不会改变系统的输入焦点。
            if !self.hwnd.0.is_null() && IsWindowVisible(self.hwnd).as_bool() {
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(Some(self.hwnd));
                let _ = SetCapture(self.hwnd);
                menu.capture = Capture(self.hwnd);
            }
        }
        self.menu = Some(menu);
    }
    pub(super) fn context_bg(&mut self, anchor: (f32, f32)) {
        self.context_inner(None, anchor, false);
    }
    pub(super) fn context(&mut self, index: Option<usize>, anchor: (f32, f32)) {
        self.context_inner(index, anchor, true);
    }
    fn context_inner(&mut self, index: Option<usize>, anchor: (f32, f32), use_selection: bool) {
        if self.preview.is_some() || self.rename.is_some() || self.down.is_some() {
            return;
        }
        let bin = self.bin();
        let selected = use_selection
            && !self.selected.is_empty()
            && index.is_none_or(|i| self.selected.contains(&i));
        let index = if selected {
            if self.selected.len() == 1 {
                self.selected.iter().copied().next()
            } else {
                None
            }
        } else {
            index
        };
        let mut menu = if let Some(i) = index {
            let item = &self.items[i];
            Menu::new(
                &item.name,
                if item.folder { "\u{e838}" } else { "\u{e8a5}" },
                index,
                anchor,
            )
        } else if selected {
            Menu::new(
                &format!("已选 {} 项", self.selected.len()),
                "\u{e762}",
                None,
                anchor,
            )
        } else {
            Menu::new(
                label(&self.path),
                if bin { "\u{e74d}" } else { "\u{e838}" },
                None,
                anchor,
            )
        };
        self.hover = index.map_or(Control::None, Control::Item);
        if bin && (selected || index.is_some()) {
            menu.row(Restore, "还原", "\u{e7a7}");
            menu.row(Copy, "复制", COPY.2);
            menu.row(Delete, "永久删除", DELETE.2);
        } else if let Some(i) = index {
            menu.tools(&[CUT, COPY, PASTE, RENAME, DELETE]);
            menu.row(Open, "打开", "\u{e8a7}");
            if self.items[i].folder {
                menu.row(Browse, "在资源管理器中打开", "\u{e838}");
            } else {
                menu.row(Preview, "快速预览", "\u{e890}");
            }
            menu.row(
                Pin,
                if self.is_pin(i) {
                    "取消置顶"
                } else {
                    "置顶"
                },
                "\u{e718}",
            );
            menu.row(Shelf, "加入暂存架", "\u{e8de}");
            menu.row(Favorite, "固定到常用项", "\u{e734}");
        } else if selected {
            menu.tools(&[CUT, COPY, DELETE]);
            if !bin {
                menu.row(Shelf, "全部加入暂存架", "\u{e8de}");
            }
            menu.row(Deselect, "取消选择", "\u{e8e6}");
        } else {
            if !bin {
                menu.row(Paste, "粘贴", PASTE.2);
                menu.row(Favorite, "固定到常用项", "\u{e734}");
            }
            menu.row(
                Browse,
                if bin {
                    "打开回收站"
                } else {
                    "在资源管理器中打开"
                },
                "\u{e8a7}",
            );
            menu.row(Refresh, "刷新", "\u{e72c}");
            if !self.filtered.is_empty() {
                menu.row(SelectAll, "全选", "\u{e8b3}");
            }
            if bin && !self.items.is_empty() {
                menu.row(Empty, "清空回收站", DELETE.2);
            }
        }
        if index.is_some() || selected {
            menu.row(Properties, "属性", "\u{e946}");
        }
        menu.separator();
        menu.row(More, "更多选项", "\u{e712}");
        self.show_menu(menu);
    }

    pub(super) fn keyboard_menu(&mut self, index: Option<usize>) {
        let v = &self.viewport;
        let point = index
            .or(self.focus)
            .and_then(|i| self.filtered.iter().position(|&j| j == i))
            .filter(|pos| v.visible(self.filtered.len()).contains(pos))
            .map(|slot| {
                (
                    v.left() + (slot % v.columns()) as f32 * v.cell_width() + 25.,
                    (v.item_y(slot) + 22.).clamp(TOP, TOP + v.body_height() - 1.),
                )
            })
            .unwrap_or((v.width - 32., v.height - 29.));
        self.context(index, point);
    }

    pub(super) fn filters(&mut self) {
        let mut menu = Menu::new("筛选", "\u{e71c}", None, (self.viewport.width - 33., 93.));
        menu.options(
            CATEGORIES
                .iter()
                .enumerate()
                .map(|(i, &(name, _))| (Kind(i), name)),
            Kind(self.kind),
            2,
        );
        menu.separator();
        menu.options(
            [
                (Days(0), "不限时间"),
                (Days(1), "今天"),
                (Days(7), "最近 7 天"),
                (Days(30), "最近 30 天"),
            ]
            .into_iter(),
            Days(self.days),
            2,
        );
        self.show_menu(menu);
    }

    pub(super) fn sort_menu(&mut self) {
        let mut menu = Menu::new(
            "排序方式",
            "\u{e8cb}",
            None,
            (self.viewport.width - 72., 93.),
        );
        if self.bin() {
            let active = match self.bin_sort.as_str() {
                "size" => "size",
                "name" => "name",
                _ => "newest",
            };
            menu.options(
                [
                    (Sort("newest"), "最近删除"),
                    (Sort("size"), "从大到小"),
                    (Sort("name"), "按名称排序"),
                ]
                .into_iter(),
                Sort(active),
                1,
            );
        } else {
            let options = [
                ("name", "名称"),
                ("modified", "最近修改"),
                ("size", "从大到小"),
                ("type", "文件类型"),
                ("arrived", "最近拖入或新增"),
            ];
            let active = options
                .iter()
                .find(|(key, _)| *key == self.sort)
                .map_or("name", |p| p.0);
            menu.options(
                options
                    .into_iter()
                    .take(if self.inbox { 5 } else { 4 })
                    .map(|(key, label)| (Sort(key), label)),
                Sort(active),
                1,
            );
        }
        self.show_menu(menu);
    }

    fn activate_menu(&mut self, action: Action, settings: &mut Value) -> bool {
        let Some(mut menu) = self.menu.take() else {
            return false;
        };
        menu.capture = Capture::default();
        self.hover = Control::None;
        let index = menu.index;
        match action {
            Close => (),
            Kind(i) => {
                self.kind = i;
                self.reset_filter(settings)
            }
            Days(days) => {
                self.days = days;
                self.reset_filter(settings)
            }
            Sort(key) => {
                if self.bin() {
                    self.bin_sort = key.into();
                    if key != "size" {
                        settings["RecycleNewestFirst"] = (key == "newest").into();
                    }
                } else {
                    self.sort = key.into();
                    safe_view(settings, &self.path)["Sort"] = key.into();
                }
                self.reset_filter(settings)
            }
            More => {
                let items = self.targets(index);
                if let Ok(context) = shell::ShellCommands::query(self.hwnd, &items, &self.path) {
                    menu.labels = context.labels();
                    menu.extensions = Some(context);
                }
                menu.extensions(0, self.bin());
                self.show_menu(menu);
            }
            Prev | Next => {
                let page = if action == Prev {
                    menu.page.saturating_sub(1)
                } else {
                    menu.page + 1
                };
                menu.extensions(page, self.bin());
                self.show_menu(menu)
            }
            Back => self.context(index, menu.anchor),
            Shell(id) => {
                if let Some(context) = menu.extensions {
                    let result = context.run(self.hwnd, id);
                    self.command_result(result, true);
                }
            }
            Restore => self.command("undelete", index),
            Copy => self.command("copy", index),
            Cut => self.command("cut", index),
            Paste => self.command("paste", index),
            Delete => self.command("delete", index),
            Properties => self.command("properties", index),
            Favorite => add_favorite(index.map_or(&self.path, |i| &self.items[i].path), settings),
            Shelf => {
                self.shelf_add = self
                    .targets(index)
                    .into_iter()
                    .map(|it| it.path.clone())
                    .collect();
            }
            Empty => empty_bin(self.hwnd),
            Refresh => {
                let _ = self.jobs.send(Job::Reload);
            }
            Browse => {
                let path = index
                    .filter(|&i| self.items[i].folder && !self.bin())
                    .map_or(&self.path, |i| &self.items[i].path);
                self.open_request = Some((path.clone(), false));
            }
            SelectAll => {
                self.selecting = true;
                self.selected = self.filtered.iter().copied().collect();
            }
            Deselect => {
                self.selected.clear();
                self.focus = None;
                self.anchor = None;
            }
            Open | Pin | Reveal | Rename | Preview => {
                let Some(i) = index else { return false };
                match action {
                    Open => return self.open(i, settings),
                    Reveal => {
                        if shell::reveal(&self.items[i]).is_err() {
                            self.error("无法在资源管理器中定位该项目。")
                        }
                    }
                    Rename => self.start_rename(i),
                    Preview => self.preview(i),
                    Pin => {
                        let key = self.items[i].name.to_lowercase();
                        if !self.pins.remove(&key) {
                            self.pins.insert(key);
                        }
                        let values: Vec<_> = self
                            .items
                            .iter()
                            .filter(|entry| self.pins.contains(&entry.name.to_lowercase()))
                            .map(|entry| &entry.name)
                            .collect();
                        safe_view(settings, &self.path)["Pinned"] = json!(values);
                        self.refilter(settings);
                    }
                    _ => unreachable!(),
                }
            }
        }
        false
    }

    pub fn menu_layout(&self) -> Option<((f32, f32), f32, f32)> {
        let m = self.menu.as_ref()?;
        Some((m.anchor, WIDTH + 2. * INSET, m.height + PAD + 2. * INSET))
    }

    pub fn menu_fresh(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| !m.presented)
    }

    pub fn draw_menu(&mut self, c: &Canvas) {
        if let Some(m) = &mut self.menu {
            m.draw(c);
            m.presented = true;
        }
    }

    pub fn menu_closing(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| m.pending.is_some())
    }

    pub fn finish_menu(&mut self, settings: &mut Value) -> bool {
        let action = self
            .menu
            .as_mut()
            .and_then(|m| m.pending.take())
            .unwrap_or(Close);
        self.activate_menu(action, settings)
    }

    pub(super) fn menu_event(
        &mut self,
        msg: u32,
        w: WPARAM,
        x: f32,
        y: f32,
        settings: &mut Value,
    ) -> bool {
        let Some(m) = self.menu.as_mut() else {
            return false;
        };
        if m.pending.is_some() {
            return false;
        }
        let hit = m.hit(x, y);
        let mut close = false;
        let mut action = None;
        match msg {
            WM_MOUSEMOVE => m.hot = hit,
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                m.down = hit;
                m.hot = hit;
            }
            WM_LBUTTONUP => {
                if let Some(i) = hit
                    && m.down.take() == Some(i)
                {
                    action = Some(m.buttons[i].action)
                } else {
                    close = true
                }
            }
            WM_MOUSEWHEEL => {
                let delta = (w.0 >> 16) as i16;
                if delta > 0 && m.page > 0 {
                    action = Some(Prev)
                }
                if delta < 0 && (m.page + 1) * PAGE < m.labels.len() {
                    action = Some(Next)
                }
            }
            WM_KEYDOWN => {
                // 标题栏关闭按钮不占用首尾两个键盘操作位。
                let n = m.buttons.len() - 1;
                match VIRTUAL_KEY(w.0 as u16) {
                    VK_ESCAPE | VK_APPS => close = true,
                    VK_BACK | VK_LEFT if m.buttons[0].action == Back => action = Some(Back),
                    VK_RIGHT if m.hot.is_some_and(|i| m.buttons[i].action == More) => {
                        action = Some(More)
                    }
                    VK_RETURN | VK_SPACE => action = m.hot.map(|i| m.buttons[i].action),
                    VK_DOWN | VK_RIGHT => m.hot = Some(m.hot.map_or(0, |i| (i + 1) % n)),
                    VK_UP | VK_LEFT => m.hot = Some(m.hot.map_or(n - 1, |i| (i + n - 1) % n)),
                    VK_HOME => m.hot = Some(0),
                    VK_END => m.hot = Some(n - 1),
                    _ => (),
                }
            }
            WM_RBUTTONUP | WM_KILLFOCUS | WM_CANCELMODE | WM_CAPTURECHANGED => close = true,
            _ => (),
        }
        let Some(action) = action.or(close.then_some(Close)) else {
            return false;
        };
        // 退场时保留捕获和选中项，窗口隐藏后再打开属性页或执行 Shell 命令。
        if m.presented && !matches!(action, More | Back | Prev | Next) {
            m.pending = Some(action);
            return false;
        }
        self.activate_menu(action, settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_pages_keep_shell_ids_and_local_hit_targets() {
        for point in [(0., 0.), (290., 0.), (0., 480.), (290., 480.)] {
            let mut menu = Menu::new("", "", Some(1), point);
            menu.labels = (1..=19).map(|i| (i * 11, format!("扩展 {i}"))).collect();
            for page in 0..3 {
                menu.extensions(page, false);
                menu.place();
                let (left, top) = (INSET, INSET);
                assert!(menu.hit(left - 1., top).is_none());
                assert_eq!(menu.buttons[0].action, Back);
                assert_eq!(menu.buttons[1].action, Reveal);
                assert_eq!(menu.buttons[2].action, Shell((page as u32 * 8 + 1) * 11));
                for (i, button) in menu.buttons.iter().enumerate() {
                    let (x, y, w, h) = button.rect;
                    assert_eq!(menu.hit(left + x + w / 2., top + y + h / 2.), Some(i));
                }
            }
        }
    }
}
