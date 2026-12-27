use super::shell::{DirectorySnapshot, Image, Item, Job, JobSender, Update};
use super::*;
use crate::draw::Canvas;
use serde_json::json;
use std::sync::Arc;
use std::{collections::HashMap, sync::mpsc::Receiver};
use windows::{
    Win32::{
        Graphics::Gdi::InvalidateRect,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

mod context;
mod viewport;
use viewport::{COMPACT, TOP, Viewport};

const CAPTION_SIZE: f32 = 12.5;
const ARRIVAL_LIMIT: usize = 100;

fn scroll_mode(path: &str, settings: &Value) -> bool {
    path != BIN && settings["FolderCompact"] != true
}

fn list_key(scroll: bool) -> &'static str {
    // 两种面板分别记住目录视图，避免分页视图设置覆盖竖向图标网格。
    if scroll { "ScrollListView" } else { "ListView" }
}

fn view_defaults<'a>(path: &str, settings: &'a Value) -> (Viewport, bool, &'a str) {
    let view = &settings["FolderViews"][path];
    let scroll = scroll_mode(path, settings);
    let list = path == BIN || view[list_key(scroll)].as_bool().unwrap_or(false);
    let inbox = settings["InboxFolder"]
        .as_str()
        .is_some_and(|p| p.eq_ignore_ascii_case(path));
    let sort = view["Sort"]
        .as_str()
        .unwrap_or(if inbox { "arrived" } else { "name" });
    (Viewport::new(scroll, list), inbox, sort)
}

fn sort_items(
    indices: &mut [usize],
    items: &[Item],
    pins: &HashSet<String>,
    sort: &str,
    arrivals: &Value,
    recycle_sort: Option<&str>,
) {
    indices.sort_by_cached_key(|&i| {
        let item = &items[i];
        let name = item.name.to_lowercase();
        let pinned = pins.contains(&name);
        let order = match (recycle_sort, sort) {
            (Some("newest"), _) | (None, "modified") => u64::MAX - item.modified,
            (Some("size"), _) | (None, "size") => u64::MAX - item.size,
            (Some(_), _) | (None, "type" | "arrived") => 0,
            _ => u64::from(!item.folder),
        };
        let suffix = if sort == "type" && !item.folder {
            extension(&name).to_string()
        } else {
            String::new()
        };
        let arrival = if sort == "arrived" {
            match arrivals[&item.name].as_str() {
                Some(value) => std::borrow::Cow::Borrowed(value),
                // 文件夹没展开时无法记录到达事件，用磁盘上的创建时间估计。
                None => std::borrow::Cow::Owned(shell::iso(if item.created > 0 {
                    item.created
                } else {
                    item.modified
                })),
            }
        } else {
            std::borrow::Cow::Borrowed("")
        };
        (!pinned, order, std::cmp::Reverse(arrival), suffix, name)
    });
}

// 预加载只需要首屏行列数和排序依据，不创建文件面板或目录监视器。
pub(super) struct FirstView {
    capacity: usize,
    pins: HashSet<String>,
    sort: String,
    arrivals: Value,
}

impl FirstView {
    pub(super) fn new(path: &str, settings: &Value, available: f32) -> Self {
        let (mut viewport, inbox, sort) = view_defaults(path, settings);
        viewport.height = Panel::height_limit(viewport.scroll, available);
        let view = &settings["FolderViews"][path];
        let arrivals = if inbox && sort == "arrived" {
            Value::Object(
                view["Arrivals"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .take(ARRIVAL_LIMIT)
                    .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.into())))
                    .collect(),
            )
        } else {
            Value::Null
        };
        Self {
            capacity: viewport.capacity(),
            pins: strings(&view["Pinned"])
                .take(PRELOAD_SCAN)
                .map(str::to_lowercase)
                .collect(),
            sort: sort.into(),
            arrivals,
        }
    }

    pub(super) fn indices(&self, items: &[Item]) -> [Vec<usize>; 2] {
        let mut indices: Vec<_> = (0..items.len()).collect();
        sort_items(
            &mut indices,
            items,
            &self.pins,
            &self.sort,
            &self.arrivals,
            None,
        );
        indices.truncate(self.capacity * 2);
        let next = indices.split_off(self.capacity.min(indices.len()));
        [indices, next]
    }
}

const CATEGORIES: &[(&str, &str)] = &[
    ("全部类型", ""),
    ("文件夹", ""),
    (
        "图片",
        "png jpg jpeg jfif gif bmp dib tif tiff webp heic heif avif ico svg svgz",
    ),
    (
        "视频",
        "mp4 mkv mov avi wmv webm m4v flv mts mpeg mpg ts 3gp",
    ),
    ("音频", "mp3 wav flac m4a aac ogg opus wma aiff amr mid"),
    ("文档", "doc docx docm rtf odt wps pages epub chm"),
    ("表格", "xls xlsx xlsm xlsb csv tsv ods et numbers"),
    ("演示文稿", "ppt pptx pptm pps ppsx odp dps key"),
    ("PDF", "pdf"),
    (
        "文本与代码",
        "txt md log ini json xml yml yaml toml html css js jsx ts tsx py cs java c cpp h rs go sql",
    ),
    ("压缩包", "zip 7z rar tar gz xz bz2 zst cab tgz"),
    (
        "程序与安装包",
        "exe msi msix appx appxbundle msixbundle bat cmd ps1 iso",
    ),
    ("快捷方式", "lnk url website"),
];

fn extension(s: &str) -> &str {
    s.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("")
}
fn kind_matches(item: &Item, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    if item.folder {
        return index == 1;
    }
    CATEGORIES[index]
        .1
        .split_whitespace()
        .any(|ext| ext.eq_ignore_ascii_case(extension(&item.name)))
}
fn label(path: &str) -> &str {
    if path == BIN {
        "回收站"
    } else {
        Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path)
    }
}
fn size(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", n as f64 / 1073741824.)
    } else if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1048576.)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.)
    } else {
        format!("{n} B")
    }
}
fn trim(s: &str, limit: usize) -> String {
    let mut count = 0;
    for (offset, c) in s.char_indices() {
        count += if c.is_ascii() { 1 } else { 2 };
        if count > limit {
            return format!("{}…", &s[..offset]);
        }
    }
    s.to_string()
}
fn selected_color(fg: u32, bg: u32) -> u32 {
    ((((fg & 0xff00ff) + (bg & 0xff00ff) * 7) / 8) & 0xff00ff)
        | ((((fg & 0x00ff00) + (bg & 0x00ff00) * 7) / 8) & 0x00ff00)
}
fn safe_view<'a>(s: &'a mut Value, path: &str) -> &'a mut Value {
    if !s["FolderViews"].is_object() {
        s["FolderViews"] = json!({});
    }
    let view = &mut s["FolderViews"][path];
    if !view.is_object() {
        *view = json!({});
    }
    view
}
fn add_favorite(path: &str, settings: &mut Value) {
    if !settings["DesktopLinks"].is_array() {
        settings["DesktopLinks"] = json!([]);
    }
    if let Some(links) = settings["DesktopLinks"].as_array_mut()
        && !links.iter().any(|link| {
            link["Target"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(path))
        })
    {
        links.push(json!({"Title":label(path),"Target":path,"OnBar":false}));
    }
    settings["ShowFavorites"] = true.into();
}

#[derive(Clone, Copy, PartialEq)]
enum Control {
    Up,
    Pin,
    View,
    Browse,
    Search,
    Clear,
    Sort,
    Filter,
    Previous,
    Next,
    Select,
    More,
    Scroll,
    Item(usize),
    None,
}

pub struct FileDrag {
    owner: HWND,
    items: Vec<Item>,
    bin: bool,
    jobs: JobSender,
}

impl FileDrag {
    pub fn run(self) {
        let items: Vec<_> = self.items.iter().collect();
        match shell::drag(self.owner, &items, self.bin) {
            Ok(()) => {
                let _ = self.jobs.send(Job::Reload);
            }
            Err(error) if error.code().0 as u32 != 0x800704c7 => {
                crate::os::notice(self.owner, &format!("拖放未完成。\n{}", error.message()));
            }
            Err(_) => {}
        }
    }
}

pub struct Panel {
    hwnd: HWND,
    root: String,
    path: String,
    jobs: JobSender,
    events: Receiver<Update>,
    snapshot: DirectorySnapshot,
    revision: u64,
    items: Arc<Vec<Item>>,
    filtered: Vec<usize>,
    selected: HashSet<usize>,
    anchor: Option<usize>,
    focus: Option<usize>,
    selecting: bool,
    query: String,
    typing: bool,
    composing: bool,
    replace_text: bool,
    rename: Option<(usize, String)>,
    viewport: Viewport,
    thumb_grab: Option<f32>,
    pinned: bool,
    pins: HashSet<String>,
    sort: String,
    kind: usize,
    days: u64,
    copy: bool,
    inbox: bool,
    bin_sort: String,
    error: String,
    hover: Control,
    menu: Option<context::Menu>,
    down: Option<(Control, f32, f32)>,
    drag: Option<FileDrag>,
    open_request: Option<(String, bool)>,
    quicklook_request: Option<String>,
    shelf_add: Vec<String>,
    zones: Vec<(RECT, String)>,
    icons: HashMap<usize, Option<Image>>,
    requested: Vec<usize>,
    preview: Option<usize>,
    preview_image: Option<Image>,
    high_surrogate: Option<u16>,
}

impl Panel {
    pub fn width(&self) -> f32 {
        if !self.viewport.scroll {
            424.
        } else if self.viewport.list {
            336.
        } else if self.revision > 0 && self.filtered.len() <= 3 {
            290.
        } else {
            330.
        }
    }

    pub fn height(path: &str, settings: &Value, available: f32) -> f32 {
        Self::height_limit(scroll_mode(path, settings), available)
    }

    fn height_limit(scroll: bool, available: f32) -> f32 {
        if scroll {
            Viewport::long_height(available)
        } else {
            COMPACT
        }
    }

    pub fn fitted_height(&self, available: f32) -> f32 {
        let limit = Self::height_limit(self.viewport.scroll, available);
        if self.bin() || self.preview.is_some() {
            return limit;
        }
        self.viewport
            .fitted_height(self.width(), self.filtered.len(), limit)
    }

    pub fn new(hwnd: HWND, path: &str, settings: &Value) -> Self {
        let (jobs, events, snapshot) = shell::watch(path.to_owned());
        let view = &settings["FolderViews"][path];
        let (viewport, inbox, sort) = view_defaults(path, settings);
        Self {
            hwnd,
            root: path.into(),
            path: path.into(),
            jobs,
            events,
            snapshot,
            revision: 0,
            items: Arc::new(vec![]),
            filtered: vec![],
            selected: HashSet::new(),
            anchor: None,
            focus: None,
            selecting: false,
            query: String::new(),
            typing: false,
            composing: false,
            replace_text: false,
            rename: None,
            viewport,
            thumb_grab: None,
            pinned: false,
            pins: strings(&view["Pinned"]).map(str::to_lowercase).collect(),
            sort: sort.into(),
            kind: 0,
            days: 0,
            copy: settings["CopyOnFolderDrop"].as_bool().unwrap_or(false),
            inbox,
            bin_sort: if settings["RecycleNewestFirst"].as_bool().unwrap_or(true) {
                "newest".into()
            } else {
                "name".into()
            },
            error: String::new(),
            hover: Control::None,
            menu: None,
            down: None,
            drag: None,
            open_request: None,
            quicklook_request: None,
            shelf_add: vec![],
            zones: vec![],
            icons: HashMap::new(),
            requested: vec![],
            preview: None,
            preview_image: None,
            high_surrogate: None,
        }
    }
    fn navigate(&mut self, path: String, settings: &Value) {
        let mut next = Self::new(self.hwnd, &path, settings);
        next.root = self.root.clone();
        next.pinned = self.pinned;
        *self = next;
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn pinned(&self) -> bool {
        self.pinned || self.rename.is_some() || self.down.is_some() || self.menu.is_some()
    }
    pub fn zones(&self) -> Vec<(RECT, String)> {
        self.zones.clone()
    }
    fn bin(&self) -> bool {
        self.path == BIN
    }
    fn is_pin(&self, i: usize) -> bool {
        self.pins.contains(&self.items[i].name.to_lowercase())
    }

    fn refilter(&mut self, settings: &Value) {
        let now = shell::now();
        let cutoff = match self.days {
            0 | 1 => 0,
            n => now.saturating_sub(n * 86400 * 10_000_000),
        };
        let today = shell::local_day(now);
        let query = SearchQuery::new(&self.query);
        self.filtered = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.modified >= cutoff
                    && (self.days != 1
                        || (item.modified != 0 && shell::local_day(item.modified) == today))
                    && kind_matches(item, self.kind)
                    && (query.matches(&item.name) || (self.bin() && query.matches(&item.path)))
            })
            .map(|(i, _)| i)
            .collect();
        let arrivals = if self.inbox {
            &settings["FolderViews"][&self.path]["Arrivals"]
        } else {
            &Value::Null
        };
        let recycle_sort = self.bin().then_some(self.bin_sort.as_str());
        sort_items(
            &mut self.filtered,
            &self.items,
            &self.pins,
            &self.sort,
            arrivals,
            recycle_sort,
        );
        self.viewport.clamp(self.filtered.len());
    }

    fn replace_items(&mut self, items: Arc<Vec<Item>>) {
        // 通知到达时目录顺序可能变化。只转移未变项目的状态，不能沿用旧下标，
        // 也不能单凭名称匹配（回收站里会出现多个同名项目）。
        let old = std::mem::replace(&mut self.items, items);
        let mut icons = std::mem::take(&mut self.icons);
        let selected = std::mem::take(&mut self.selected);
        let focus = self.focus.take();
        let anchor = self.anchor.take();
        let preview = self.preview.take().and_then(|i| old.get(i));
        let tracked: HashMap<_, _> = icons
            .keys()
            .chain(&selected)
            .chain(&focus)
            .chain(&anchor)
            .map(|&i| (&old[i], i))
            .collect();
        if !tracked.is_empty() {
            for (i, item) in self.items.iter().enumerate() {
                let Some(&j) = tracked.get(item) else {
                    continue;
                };
                if selected.contains(&j) {
                    self.selected.insert(i);
                }
                if focus == Some(j) {
                    self.focus = Some(i);
                }
                if anchor == Some(j) {
                    self.anchor = Some(i);
                }
                if let Some(image) = icons.remove(&j) {
                    self.icons.insert(i, image);
                }
            }
        }
        self.requested.clear();
        self.hover = Control::None;
        self.preview = preview.and_then(|previous| {
            self.items
                .iter()
                .position(|item| !item.folder && item.path == previous.path)
        });
        if self.preview.and_then(|i| self.items.get(i)) != preview {
            self.preview_image = None;
        }
    }

    pub fn refresh(&mut self, settings: &mut Value) -> bool {
        // 菜单关闭前保留初始目录快照，避免异步更新后操作到不同的文件。
        if self.down.is_some() || self.rename.is_some() || self.menu.is_some() {
            return false;
        }
        let mut changed = false;
        let mut latest = self.snapshot.lock().unwrap().take();
        while let Some(update) = latest.take().or_else(|| self.events.try_recv().ok()) {
            match update {
                Update::Entries(rev, items) => {
                    changed = true;
                    if self.inbox && self.revision != 0 {
                        let old: HashSet<_> = self.items.iter().map(|item| &item.name).collect();
                        let stamp = shell::iso(shell::now());
                        let view = safe_view(settings, &self.path);
                        if !view["Arrivals"].is_object() {
                            view["Arrivals"] = json!({});
                        }
                        for item in items.iter() {
                            if !old.contains(&item.name) {
                                view["Arrivals"][&item.name] = stamp.clone().into();
                            }
                        }
                        if let Some(a) = view["Arrivals"].as_object_mut()
                            && a.len() > ARRIVAL_LIMIT
                        {
                            let mut ordered: Vec<_> = std::mem::take(a).into_iter().collect();
                            ordered.sort_by(|(_, l), (_, r)| r.as_str().cmp(&l.as_str()));
                            a.extend(ordered.into_iter().take(ARRIVAL_LIMIT));
                        }
                    }
                    self.replace_items(items);
                    self.revision = rev;
                    if let Some(i) = self.preview
                        && self.preview_image.is_none()
                    {
                        let _ = self.jobs.send(Job::Preview(rev, i));
                    }
                    self.error.clear();
                    self.refilter(settings);
                    if self.days != 0 {
                        let visible: HashSet<_> = self.filtered.iter().copied().collect();
                        self.selected.retain(|i| visible.contains(i));
                        self.focus = self.focus.filter(|i| visible.contains(i));
                        self.anchor = self.anchor.filter(|i| visible.contains(i));
                    }
                }
                Update::Error(e) => {
                    changed = true;
                    self.error = e;
                    self.hover = Control::None;
                    self.selected.clear();
                    self.anchor = None;
                    self.focus = None;
                    self.items = Arc::new(vec![]);
                    self.filtered.clear();
                    self.preview = None;
                    self.preview_image = None;
                    self.icons.clear();
                    self.requested.clear();
                    self.viewport.reset();
                }
                Update::Icon(rev, i, preview, image)
                    if rev == self.revision && i < self.items.len() =>
                {
                    if preview {
                        if self.preview == Some(i) {
                            changed = true;
                            self.preview_image = image
                        }
                    } else {
                        changed |= self.preview.is_none() && self.requested.contains(&i);
                        self.icons.insert(i, image);
                    }
                }
                _ => {}
            }
        }
        changed
    }

    pub fn needs_motion(&self, x: f32, y: f32) -> bool {
        if let Some(menu) = &self.menu {
            return menu.changed(x, y);
        }
        self.down.is_some() || self.hover != self.hit(x, y)
    }

    pub fn scrolling(&self) -> bool {
        self.viewport.scrolling()
            && self.down.is_none()
            && self.menu.is_none()
            && self.rename.is_none()
            && self.preview.is_none()
    }

    pub fn advance_scroll(&mut self, now: std::time::Instant, x: f32, y: f32) -> bool {
        if !self.scrolling() || !self.viewport.advance(now) {
            return false;
        }
        self.hover = self.hit(x, y);
        true
    }

    fn hit(&self, x: f32, y: f32) -> Control {
        let v = &self.viewport;
        let right = v.width;
        if (right - 12. ..right - 1.).contains(&x)
            && (TOP..v.height - 55.).contains(&y)
            && self.preview.is_none()
            && v.thumb(self.filtered.len()).is_some()
        {
            return Control::Scroll;
        }
        if !(12.0..right - 12.).contains(&x) {
            return Control::None;
        }
        if (10.0..52.).contains(&y) {
            return if x < 50. {
                if self.path != self.root || self.preview.is_some() {
                    Control::Up
                } else {
                    Control::None
                }
            } else if x >= right - 52. {
                Control::Browse
            } else if self.preview.is_some() {
                Control::None
            } else if x >= right - 90. {
                Control::View
            } else if x >= right - 128. {
                Control::Pin
            } else {
                Control::None
            };
        }
        if (v.height - 45. ..v.height - 7.).contains(&y) {
            return if x >= right - 50. && v.scroll && self.preview.is_none() {
                Control::More
            } else if x >= right - 50. {
                Control::Next
            } else if (!v.scroll || self.preview.is_some())
                && (right - 122. ..right - 86.).contains(&x)
            {
                Control::Previous
            } else if self.preview.is_some() {
                Control::None
            } else if x < 82. {
                Control::Select
            } else if !v.scroll && (250. ..294.).contains(&x) {
                Control::More
            } else {
                Control::None
            };
        }
        if self.preview.is_some() {
            return Control::None;
        }
        if (56.0..94.).contains(&y) {
            return if x >= right - 52. {
                Control::Filter
            } else if x >= right - 90. {
                Control::Sort
            } else if x >= right - 134. && (!self.query.is_empty() || self.rename.is_some()) {
                Control::Clear
            } else {
                Control::Search
            };
        }
        if let Some(slot) = v.item_at(x, y)
            && let Some(&i) = self.filtered.get(slot)
        {
            return Control::Item(i);
        }
        Control::None
    }

    pub fn draw(&mut self, c: &Canvas) {
        let resized = self.viewport.height != c.h.round() || self.viewport.width != c.w.round();
        self.viewport.height = c.h.round();
        self.viewport.width = c.w.round();
        let right = self.viewport.width;
        if resized
            && let Some(focus) = self.focus
            && let Some(index) = self.filtered.iter().position(|&i| i == focus)
        {
            // 切换视图时旧画布可能只有一行，按新容量再定位键盘焦点和分页。
            self.viewport.reveal(index);
        }
        self.viewport.clamp(self.filtered.len());
        let v = &self.viewport;
        let footer = v.height - 44.;
        let soft = selected_color(c.accent, c.card);
        let button = |id: Control, glyph: &str, x: f32, y: f32, on: bool| {
            if on || self.hover == id {
                c.fill(x, y, 34., 34., 11., soft);
            }
            c.icon(glyph, x, y, 34., 34., 16., if on { c.accent } else { c.fg });
        };
        self.zones.clear();
        let rect = |x: f32, y: f32, w: f32, h: f32| RECT {
            left: (x * c.dpi).round() as i32,
            top: (y * c.dpi).round() as i32,
            right: ((x + w) * c.dpi).round() as i32,
            bottom: ((y + h) * c.dpi).round() as i32,
        };
        let preview = self.preview;
        let back = self.path != self.root || preview.is_some();
        if !back {
            c.icon(
                if self.bin() { "\u{e74d}" } else { "\u{e838}" },
                14.,
                13.,
                34.,
                34.,
                18.,
                c.accent,
            );
        } else {
            button(Control::Up, "\u{e72b}", 14., 13., false);
        }
        let title = preview
            .map(|i| self.items[i].name.as_str())
            .unwrap_or_else(|| label(&self.path));
        c.text(
            &trim(title, if preview.is_some() { 36 } else { 26 }),
            53.,
            12.,
            right - if preview.is_some() { 109. } else { 190. },
            36.,
            16.,
            c.fg,
            true,
        );
        button(Control::Browse, "\u{e8a7}", right - 50., 13., false);
        if !v.scroll || preview.is_some() {
            button(Control::Previous, "\u{e76b}", right - 122., footer, false);
            button(Control::Next, "\u{e76c}", right - 50., footer, false);
        }
        if let Some(i) = preview {
            let area = v.height - 138.;
            c.fill(16., 58., right - 32., area, 15., c.card);
            if let Some(image) = &self.preview_image {
                let scale = ((right - 50.) / image.w as f32).min((area - 18.) / image.h as f32);
                let (w, h) = (image.w as f32 * scale, image.h as f32 * scale);
                c.image_cached(
                    image.id,
                    &image.bytes,
                    image.w,
                    image.h,
                    (right - w) * 0.5,
                    58. + (area - h) * 0.5,
                    w,
                    h,
                );
            } else {
                c.center(
                    "预览 · 按 Enter 打开原文件",
                    16.,
                    58.,
                    right - 32.,
                    area,
                    13.,
                    c.sub,
                    false,
                );
            }
            let item = &self.items[i];
            c.text(
                &format!("{}    {}", size(item.size), shell::date(item.modified)),
                20.,
                footer - 9.,
                right - 154.,
                42.,
                13.,
                c.sub,
                false,
            );
            return;
        }
        self.zones.push((rect(0., 0., c.w, c.h), self.path.clone()));
        button(Control::Pin, "\u{e718}", right - 128., 13., self.pinned);
        button(
            Control::View,
            if v.list { "\u{e80a}" } else { "\u{e8fd}" },
            right - 89.,
            13.,
            false,
        );
        c.fill(
            16.,
            56.,
            right - 114.,
            37.,
            12.,
            if self.typing { soft } else { c.card },
        );
        c.icon(
            if self.rename.is_some() {
                "\u{e8ac}"
            } else {
                "\u{e721}"
            },
            18.,
            56.,
            36.,
            37.,
            14.,
            c.sub,
        );
        let query = self
            .rename
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or(&self.query);
        let box_w = (right - 189.).max(40.);
        let text = if self.typing && !self.replace_text {
            // 按实际像素宽度从右侧保留末尾字符，不再硬截断 16 字符。
            let mut slice = query;
            let caret_w = c.measure("│", 13.);
            while !slice.is_empty() && c.measure(slice, 13.) + caret_w > box_w {
                let mut iter = slice.chars();
                iter.next();
                slice = iter.as_str();
            }
            format!("{slice}│")
        } else if query.is_empty() {
            "搜索名称或拼音首字母".into()
        } else {
            query.into()
        };
        if self.typing && self.replace_text {
            c.tint(52., 61., right - 192., 27., 5., c.accent, 0.18);
        }
        c.text(
            &text,
            55.,
            56.,
            right - 189.,
            37.,
            13.,
            if query.is_empty() { c.sub } else { c.fg },
            false,
        );
        if !query.is_empty() {
            button(Control::Clear, "\u{e711}", right - 134., 57., false);
        }
        button(Control::Sort, "\u{e8cb}", right - 89., 57., false);
        button(
            Control::Filter,
            "\u{e71c}",
            right - 50.,
            57.,
            self.kind != 0 || self.days != 0,
        );
        if self.filtered.is_empty() {
            let center = TOP + v.body_height() * 0.5;
            let hint = if !self.error.is_empty() {
                trim(&self.error, 46)
            } else if self.revision == 0 {
                "正在读取…".into()
            } else if !self.items.is_empty() {
                "没有符合条件的项目".into()
            } else if self.bin() {
                "回收站是空的".into()
            } else if self.copy {
                "拖入文件即可复制".into()
            } else {
                "拖入文件即可移动".into()
            };
            c.icon(
                if self.bin() { "\u{e74d}" } else { "\u{e838}" },
                0.,
                center - 35.,
                right,
                40.,
                30.,
                c.sub,
            );
            c.center(&hint, 22., center + 5., right - 44., 30., 13., c.sub, false);
        }
        let range = v.visible(self.filtered.len());
        let visible = &self.filtered[range.clone()];
        if self.icons.len() > 384 {
            self.icons.retain(|i, _| visible.contains(i));
        }
        if visible != self.requested {
            self.requested.clear();
            self.requested.extend_from_slice(visible);
            // 命中时本帧直接显示。缺失项交给 Shell 线程，空任务也会取消上一屏。
            shell::fill_cached(&self.items, visible, &mut self.icons);
            let missing = visible
                .iter()
                .copied()
                .filter(|i| !self.icons.contains_key(i))
                .collect();
            let _ = self.jobs.send(Job::Icons(self.revision, missing));
        }
        c.clip(0., TOP, right, v.body_height());
        for (slot, &i) in visible.iter().enumerate() {
            let item = &self.items[i];
            let x = v.left() + 1. + (slot % v.columns()) as f32 * v.cell_width();
            let y = v.item_y(range.start + slot);
            let w = v.cell_width() - 2.;
            let h = v.pitch() - 2.;
            if item.folder && !self.bin() {
                let top = y.max(TOP);
                let bottom = (y + h).min(TOP + v.body_height());
                let zone = rect(x, top, w, bottom - top);
                if zone.bottom > zone.top {
                    self.zones.push((zone, item.path.clone()));
                }
            }
            let active = self.selected.contains(&i) || self.focus == Some(i);
            if self.hover == Control::Item(i) || active {
                c.fill(x, y, w, h, 10., if active { soft } else { c.card });
            }
            let (ix, iy, side) = if v.list {
                (x + 7., y + 7., 30.)
            } else {
                (x + (w - 40.) * 0.5, y + (h - 74.) * 0.5, 40.)
            };
            if let Some(Some(image)) = self.icons.get(&i) {
                c.image_cached(image.id, &image.bytes, image.w, image.h, ix, iy, side, side);
            } else {
                c.icon(
                    if item.folder { "\u{e838}" } else { "\u{e8a5}" },
                    ix,
                    iy,
                    side,
                    side,
                    side * 0.78,
                    c.accent,
                );
            }
            if v.list {
                let date = shell::date(item.modified);
                let date_w = c.measure(&date, 11.).ceil() + 1.;
                let text_w = w - date_w - 74.;
                c.text(&item.name, x + 49., y + 1., text_w, 23., 13., c.fg, false);
                let info = if self.bin() {
                    if item.size > 0 {
                        format!("{}  ·  {}", size(item.size), trim(&item.path, 32))
                    } else {
                        trim(&item.path, 40)
                    }
                } else if item.folder {
                    "文件夹".into()
                } else {
                    size(item.size)
                };
                c.text(&info, x + 49., y + 22., text_w, 20., 11., c.sub, false);
                c.text(
                    &date,
                    x + w - date_w - 12.,
                    y,
                    date_w,
                    42.,
                    11.,
                    c.sub,
                    false,
                );
            } else {
                let name = if !item.folder
                    && matches!(
                        extension(&item.name).to_ascii_lowercase().as_str(),
                        "lnk" | "url"
                    ) {
                    item.name
                        .rsplit_once('.')
                        .map_or(item.name.as_str(), |v| v.0)
                } else {
                    &item.name
                };
                // 放不下时把短扩展名整体移到第二行，避免只剩一个字母。
                let wrapped;
                let label = if !item.folder
                    && let Some((stem, ext)) = name.rsplit_once('.')
                    && !stem.is_empty()
                    && (1..=6).contains(&ext.len())
                    && c.measure(name, CAPTION_SIZE) > w - 6.
                    && c.measure(stem, CAPTION_SIZE) <= w - 6.
                {
                    wrapped = format!("{stem}\n.{ext}");
                    &wrapped
                } else {
                    name
                };
                c.caption(label, x + 3., iy + 44., w - 6., 31., CAPTION_SIZE, c.fg);
            }
            if self.selected.contains(&i) || self.is_pin(i) {
                c.icon(
                    if self.selected.contains(&i) {
                        "\u{e73e}"
                    } else {
                        "\u{e718}"
                    },
                    x + 1.,
                    y + 1.,
                    17.,
                    17.,
                    12.,
                    c.accent,
                );
            }
        }
        c.unclip();
        if let Some((y, height)) = v.thumb(self.filtered.len()) {
            let active = self.hover == Control::Scroll || self.thumb_grab.is_some();
            // Fluent 自适应滚动条：静息 3px，悬停/拖拽平滑展宽至 6px 并显现浅轨道。
            let bar_w = if active { 6. } else { 3. };
            let bar_x = right - 4. - bar_w;
            if active {
                c.tint(bar_x, TOP, bar_w, v.body_height(), bar_w * 0.5, c.fg, 0.08);
            }
            c.tint(
                bar_x,
                y,
                bar_w,
                height,
                bar_w * 0.5,
                if active { c.accent } else { c.fg },
                if active { 0.82 } else { 0.34 },
            );
            // 顶部/底部轻微滚出提示渐隐线
            if y > TOP + 2. {
                c.fill_linear_gradient(
                    14.,
                    TOP,
                    right - 28.,
                    8.,
                    0.,
                    (0., TOP),
                    (0., TOP + 8.),
                    &[(0., c.bg, 0.42), (1., c.bg, 0.)],
                );
            }
            if y + height < TOP + v.body_height() - 2. {
                let by = TOP + v.body_height() - 8.;
                c.fill_linear_gradient(
                    14.,
                    by,
                    right - 28.,
                    8.,
                    0.,
                    (0., by),
                    (0., by + 8.),
                    &[(0., c.bg, 0.), (1., c.bg, 0.42)],
                );
            }
        }
        c.tint(17., footer - 7., right - 34., 1., 0., c.fg, 0.1);
        c.fill(16., footer + 3., 63., 28., 12., soft);
        c.center(
            if self.selecting { "完成" } else { "多选" },
            16.,
            footer + 3.,
            63.,
            28.,
            12.,
            c.accent,
            true,
        );
        let status = if self.rename.is_some() {
            "回车确认新名称".into()
        } else if !self.selected.is_empty() {
            format!("已选 {} 项", self.selected.len())
        } else if let Control::Item(i) = self.hover
            && let Some(item) = self.items.get(i)
        {
            item.name.clone()
        } else if self.days != 0 {
            format!("{}天内 · {} 项", self.days, self.filtered.len())
        } else if self.kind != 0 {
            format!("{} · {} 项", CATEGORIES[self.kind].0, self.filtered.len())
        } else if self.bin() {
            let total: u64 = self.filtered.iter().map(|&i| self.items[i].size).sum();
            if total > 0 {
                format!("共 {} 项  ·  {}", self.filtered.len(), size(total))
            } else {
                format!("共 {} 项", self.filtered.len())
            }
        } else if v.scroll && self.filtered.len() > v.capacity() {
            format!(
                "{}–{} / {} 项  ·  拖入{}",
                range.start + 1,
                range.end,
                self.filtered.len(),
                if self.copy { "复制" } else { "移动" }
            )
        } else {
            format!(
                "{} 项  ·  拖入{}",
                self.filtered.len(),
                if self.copy { "复制" } else { "移动" }
            )
        };
        let more_x = if v.scroll { right - 50. } else { 256. };
        c.text(&status, 90., footer, more_x - 92., 34., 12., c.sub, false);
        button(Control::More, "\u{e712}", more_x, footer, false);
        if !v.scroll {
            let page = v.start() / v.capacity() + 1;
            let pages = self.filtered.len().div_ceil(v.capacity()).max(1);
            c.center(
                &format!("{page}/{pages}"),
                325.,
                footer,
                58.,
                34.,
                11.,
                c.sub,
                false,
            );
        }
        if self.menu.is_some() {
            self.zones.clear();
        }
    }

    fn error(&self, text: &str) {
        crate::os::notice(self.hwnd, text);
    }
    fn open(&mut self, i: usize, settings: &mut Value) -> bool {
        if self.bin() {
            self.command("undelete", Some(i));
            return false;
        }
        let path = self.items[i].path.clone();
        if self.items[i].folder {
            self.navigate(path, settings);
            return false;
        }
        self.open_request = Some((path, true));
        !self.pinned
    }

    pub fn take_open(&mut self) -> Option<(String, bool)> {
        self.open_request.take()
    }
    pub fn take_quicklook(&mut self) -> Option<String> {
        self.quicklook_request.take()
    }
    pub fn take_shelf_add(&mut self) -> Vec<String> {
        std::mem::take(&mut self.shelf_add)
    }
    fn create_new_folder(&mut self) {
        if self.bin() {
            return;
        }
        let base = std::path::Path::new(&self.path);
        let mut name = "新建文件夹".to_owned();
        let mut n = 2u32;
        while base.join(&name).exists() && n < 999 {
            name = format!("新建文件夹 ({n})");
            n += 1;
        }
        if std::fs::create_dir(base.join(&name)).is_ok() {
            let _ = self.jobs.send(Job::Reload);
        }
    }

    fn targets(&self, index: Option<usize>) -> Vec<&Item> {
        match index {
            Some(i) if !self.selected.contains(&i) => vec![&self.items[i]],
            _ => self.selected.iter().map(|&i| &self.items[i]).collect(),
        }
    }
    fn command(&mut self, verb: &str, index: Option<usize>) {
        let items = self.targets(index);
        let path = if verb == "paste" && items.len() == 1 && items[0].folder && index.is_some() {
            &items[0].path
        } else {
            &self.path
        };
        if items.is_empty() && !matches!(verb, "paste" | "empty") {
            return;
        }
        let result = shell::command(self.hwnd, &items, path, verb);
        self.command_result(result, !matches!(verb, "copy" | "cut" | "properties"));
    }

    pub fn take_drag(&mut self) -> Option<FileDrag> {
        self.drag.take()
    }
    fn command_result(&self, result: windows::core::Result<()>, reload: bool) {
        if let Err(err) = result {
            if err.code().0 as u32 != 0x800704c7 {
                self.error(&format!("操作未完成\n{}", err.message()));
            }
        } else if reload {
            let _ = self.jobs.send(Job::Reload);
        }
    }
    fn start_rename(&mut self, i: usize) {
        if self.bin() {
            return;
        }
        self.typing = true;
        self.replace_text = true;
        self.rename = Some((i, self.items[i].name.clone()));
    }
    fn preview(&mut self, i: usize) {
        if self.items[i].folder {
            return;
        }
        let path = self.items[i].path.clone();
        if !self.bin() && !path.is_empty() && std::path::Path::new(&path).exists() {
            self.focus = Some(i);
            self.quicklook_request = Some(path);
            return;
        }
        if self.bin() {
            return;
        }
        self.preview = Some(i);
        self.focus = Some(i);
        self.preview_image = None;
        let _ = self.jobs.send(Job::Preview(self.revision, i));
    }
    fn step(&mut self, delta: isize) {
        if let Some(index) = self.preview {
            let Some(pos) = self.filtered.iter().position(|&i| i == index) else {
                return;
            };
            let count = self.filtered.len();
            for n in 1..=count {
                let j = (pos as isize + delta * n as isize).rem_euclid(count as isize) as usize;
                if !self.items[self.filtered[j]].folder {
                    self.viewport.reveal(j);
                    self.preview(self.filtered[j]);
                    break;
                }
            }
        } else {
            self.viewport.page(delta, self.filtered.len());
            self.focus = None;
            self.hover = Control::None;
        }
    }
    fn up(&mut self, settings: &Value) -> bool {
        if self.preview.take().is_some() {
            self.preview_image = None;
            return false;
        }
        if self.path == self.root {
            return true;
        }
        if let Some(parent) = Path::new(&self.path).parent() {
            self.navigate(parent.to_string_lossy().into(), settings);
        }
        false
    }
    fn reset_filter(&mut self, settings: &Value) {
        self.selected.clear();
        self.anchor = None;
        self.focus = None;
        self.hover = Control::None;
        self.viewport.reset();
        self.refilter(settings);
    }
    fn cancel_input(&mut self, settings: &Value) {
        if self.rename.take().is_none() {
            self.query.clear();
            self.reset_filter(settings);
        }
        self.typing = false;
        self.replace_text = false;
    }

    fn select(&mut self, i: usize, shift: bool, ctrl: bool) {
        self.selecting = true;
        // 选择起点独立于鼠标悬停和键盘焦点，跨页、滚动后仍可继续 Shift 选择。
        if shift
            && let Some(anchor) = self.anchor.or(self.focus)
            && let Some(a) = self.filtered.iter().position(|&j| j == anchor)
            && let Some(b) = self.filtered.iter().position(|&j| j == i)
        {
            self.anchor = Some(anchor);
            if !ctrl {
                self.selected.clear();
            }
            self.selected.extend(&self.filtered[a.min(b)..=a.max(b)]);
        } else {
            self.anchor = Some(i);
            if !self.selected.insert(i) {
                self.selected.remove(&i);
                if self.selected.is_empty() {
                    self.selecting = false;
                }
            }
        }
        self.focus = Some(i);
    }

    fn click(&mut self, button: Control, settings: &mut Value) -> bool {
        if self.rename.is_some() && !matches!(button, Control::Clear | Control::Search) {
            return false;
        }
        self.typing = button == Control::Search;
        self.replace_text = false;
        match button {
            Control::Up => return self.up(settings),
            Control::Pin => self.pinned = !self.pinned,
            Control::Browse => {
                let path = self
                    .preview
                    .map(|i| self.items[i].path.as_str())
                    .unwrap_or(&self.path);
                self.open_request = Some((path.to_owned(), false));
                return !self.pinned;
            }
            Control::View => {
                self.viewport.list = !self.viewport.list;
                if !self.bin() {
                    safe_view(settings, &self.path)[list_key(self.viewport.scroll)] =
                        self.viewport.list.into();
                }
                self.viewport.reset();
                if let Some(index) = self
                    .focus
                    .and_then(|i| self.filtered.iter().position(|&j| j == i))
                {
                    self.viewport.reveal(index);
                }
            }
            Control::Clear => self.cancel_input(settings),
            Control::Previous => self.step(-1),
            Control::Next => self.step(1),
            Control::Select => {
                self.selecting = !self.selecting;
                self.selected.clear();
                self.anchor = None;
                self.focus = None;
            }
            Control::More => self.context(
                None,
                (self.viewport.width - 33., self.viewport.height - 28.),
            ),
            Control::Filter => self.filters(),
            Control::Sort => self.sort_menu(),
            Control::Item(i) => {
                let ctrl = pressed(VK_CONTROL);
                let shift = pressed(VK_SHIFT);
                if self.selecting || ctrl || shift {
                    self.select(i, shift, ctrl);
                } else if self.bin() {
                    self.focus = Some(i);
                } else if settings["SingleClickSelect"] == true {
                    self.focus = Some(i);
                    self.selected.clear();
                    self.selected.insert(i);
                    self.anchor = Some(i);
                } else {
                    return self.open(i, settings);
                }
            }
            _ => {}
        }
        false
    }

    fn key(&mut self, key: VIRTUAL_KEY, settings: &mut Value) -> bool {
        let ctrl = pressed(VK_CONTROL);
        if self.preview.is_some() {
            match key {
                VK_ESCAPE | VK_SPACE | VK_BACK => return self.up(settings),
                VK_LEFT | VK_UP => self.step(-1),
                VK_RIGHT | VK_DOWN => self.step(1),
                VK_RETURN => {
                    if let Some(i) = self.preview {
                        return self.open(i, settings);
                    }
                }
                _ => {}
            }
            return false;
        }
        if self.typing {
            match key {
                VK_ESCAPE => self.cancel_input(settings),
                VK_BACK => {
                    let replace = std::mem::take(&mut self.replace_text);
                    if let Some((_, ref mut name)) = self.rename {
                        if replace {
                            name.clear();
                        } else {
                            name.pop();
                        }
                    } else {
                        if replace {
                            self.query.clear();
                        } else {
                            self.query.pop();
                        }
                        self.reset_filter(settings);
                    }
                }
                VK_RETURN => {
                    if let Some((i, name)) = self.rename.clone() {
                        let old_lower = self.items[i].name.to_lowercase();
                        if shell::rename(self.hwnd, &self.items[i], &name).is_err() {
                            self.error("无法重命名，请检查名称或权限。");
                        } else {
                            // 若被重命名项目已置顶，同步更新置顶列表防止置顶丢失。
                            if self.pins.remove(&old_lower) {
                                let new_lower = name.to_lowercase();
                                self.pins.insert(new_lower);
                                let mut list: Vec<_> = self.pins.iter().cloned().collect();
                                list.sort();
                                safe_view(settings, &self.path)["Pinned"] = json!(list);
                            }
                            self.rename = None;
                            self.typing = false;
                            let _ = self.jobs.send(Job::Reload);
                        }
                    } else if let Some(&i) = self.filtered.first() {
                        self.typing = false;
                        return self.open(i, settings);
                    }
                }
                VK_DOWN if self.rename.is_none() => {
                    self.typing = false;
                    self.focus = self.filtered.first().copied();
                    self.viewport.reset();
                }
                VK_A if ctrl => self.replace_text = true,
                VK_RIGHT | VK_END => self.replace_text = false,
                VK_V if ctrl => {
                    let paste = crate::actions::paste(self.hwnd);
                    if !paste.is_empty() {
                        let replace = std::mem::take(&mut self.replace_text);
                        if let Some((_, name)) = &mut self.rename {
                            if replace {
                                name.clear();
                            }
                            name.push_str(&paste.chars().take(255).collect::<String>());
                        } else {
                            if replace {
                                self.query.clear();
                            }
                            self.query
                                .push_str(&paste.chars().take(255).collect::<String>());
                            self.reset_filter(settings);
                        }
                    }
                }
                _ => {}
            }
            return false;
        }
        let index = self
            .focus
            .or(match self.hover {
                Control::Item(i) => Some(i),
                _ => None,
            })
            .filter(|&i| i < self.items.len());
        // 滚动后悬停项可能不在选择内，键盘批处理始终作用于已选项目。
        let target = index.filter(|_| self.selected.is_empty());
        match key {
            VK_ESCAPE if self.selecting || !self.selected.is_empty() => {
                self.selecting = false;
                self.selected.clear();
                self.anchor = None;
                self.focus = None;
            }
            VK_ESCAPE if !self.query.is_empty() => self.cancel_input(settings),
            VK_ESCAPE => return true,
            VK_F if ctrl => self.typing = true,
            VK_A if ctrl => {
                self.selecting = true;
                self.selected = self.filtered.iter().copied().collect();
            }
            VK_C if ctrl && pressed(VK_SHIFT) => {
                let paths: Vec<String> = self
                    .targets(target)
                    .into_iter()
                    .map(|it| it.path.clone())
                    .collect();
                if !paths.is_empty() {
                    crate::os::copy_text(self.hwnd, &paths.join("\r\n"));
                }
            }
            VK_N if ctrl && pressed(VK_SHIFT) && !self.bin() => self.create_new_folder(),
            VK_S if ctrl && pressed(VK_SHIFT) && !self.bin() => {
                self.shelf_add = self
                    .targets(target)
                    .into_iter()
                    .map(|it| it.path.clone())
                    .collect();
            }
            VK_C if ctrl => self.command("copy", target),
            VK_X if ctrl && !self.bin() => self.command("cut", target),
            VK_V if ctrl && !self.bin() => self.command("paste", None),
            VK_DELETE => self.command("delete", target),
            VK_F2 => {
                if let Some(i) = index {
                    self.start_rename(i)
                }
            }
            VK_F5 => {
                let _ = self.jobs.send(Job::Reload);
            }
            VK_APPS => self.keyboard_menu(target),
            VK_F10 if pressed(VK_SHIFT) => self.keyboard_menu(target),
            VK_RETURN => {
                if let Some(i) = index {
                    return self.open(i, settings);
                }
            }
            VK_SPACE => {
                if let Some(i) = index {
                    self.preview(i)
                }
            }
            VK_BACK => return self.up(settings),
            VK_UP if pressed(VK_MENU) => return self.up(settings),
            VK_PRIOR => self.step(-1),
            VK_NEXT => self.step(1),
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END => {
                let step = self.viewport.columns() as isize;
                let delta = match key {
                    VK_LEFT => -1,
                    VK_RIGHT => 1,
                    VK_UP => -step,
                    _ => step,
                };
                let current = index.and_then(|i| self.filtered.iter().position(|&j| j == i));
                let last = self.filtered.len().saturating_sub(1);
                let next = match key {
                    VK_HOME => 0,
                    VK_END => last,
                    _ => current
                        .map(|n| n.saturating_add_signed(delta))
                        .unwrap_or_else(|| self.viewport.visible(self.filtered.len()).start)
                        .min(last),
                };
                self.focus = self.filtered.get(next).copied();
                if pressed(VK_SHIFT) {
                    if let Some(item_idx) = self.focus {
                        self.selecting = true;
                        self.selected.insert(item_idx);
                    }
                } else if !self.selecting && !self.selected.is_empty() {
                    // 单击选中模式或非多选态下用方向键移动焦点时同步更新单选目标，避免误删旧项。
                    self.selected.clear();
                    if let Some(item_idx) = self.focus {
                        if settings["SingleClickSelect"] == true {
                            self.selected.insert(item_idx);
                            self.anchor = Some(item_idx);
                        }
                    }
                }
                self.hover = Control::None;
                self.viewport.reveal(next);
            }
            _ => {}
        }
        false
    }

    fn character(&mut self, value: u16, settings: &Value) {
        if !self.typing && value == b'/' as u16 {
            self.typing = true;
            return;
        }
        if self.preview.is_some() || value < 32 || (!self.typing && value == 32) {
            return;
        }
        if (0xd800..=0xdbff).contains(&value) {
            self.high_surrogate = Some(value);
            return;
        }
        let decoded =
            char::decode_utf16(self.high_surrogate.take().into_iter().chain([value])).next();
        let Some(Ok(ch)) = decoded else { return };
        self.typing = true;
        let replace = std::mem::take(&mut self.replace_text);
        if let Some((_, name)) = &mut self.rename {
            if replace {
                name.clear();
            }
            if name.len() < 1024 {
                name.push(ch);
            }
        } else {
            if replace {
                self.query.clear();
            }
            if self.query.len() < 255 {
                self.query.push(ch);
            }
            self.reset_filter(settings);
        }
    }

    pub fn event(
        &mut self,
        msg: u32,
        w: WPARAM,
        _l: LPARAM,
        x: f32,
        y: f32,
        settings: &mut Value,
    ) -> bool {
        if self.menu.is_some() && !matches!(msg, WM_CHANGED | WM_TIMER) {
            return self.menu_event(msg, w, x, y, settings);
        }
        let at = self.hit(x, y);
        match msg {
            WM_TIMER => {
                if !self.refresh(settings) {
                    return false;
                }
            }
            WM_CHANGED => {
                let _ = self.jobs.send(Job::Reload);
            }
            WM_MOUSEMOVE => {
                if let Some(offset) = self.thumb_grab {
                    self.viewport.drag(y - offset, self.filtered.len());
                    self.hover = Control::Scroll;
                    return false;
                }
                if let Some((Control::Item(i), px, py)) = self.down
                    && ((x - px).abs() > 5. || (y - py).abs() > 5.)
                {
                    self.down = None;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    if w.0 & 1 != 0 {
                        let items: Vec<_> = self.targets(Some(i)).into_iter().cloned().collect();
                        if !items.is_empty() {
                            self.drag = Some(FileDrag {
                                owner: self.hwnd,
                                items,
                                bin: self.bin(),
                                jobs: self.jobs.clone(),
                            });
                        }
                    }
                }
                if self.hover == at {
                    return false;
                }
                self.hover = at;
            }
            WM_LBUTTONDOWN => {
                if !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = SetFocus(Some(self.hwnd));
                        let _ = SetCapture(self.hwnd);
                    }
                }
                self.down = Some((at, x, y));
                if at == Control::Scroll
                    && let Some((top, h)) = self.viewport.thumb(self.filtered.len())
                {
                    let offset = if (top..top + h).contains(&y) {
                        y - top
                    } else {
                        h * 0.5
                    };
                    self.thumb_grab = Some(offset);
                    self.viewport.drag(y - offset, self.filtered.len());
                    self.focus = None;
                }
            }
            WM_LBUTTONDBLCLK => {
                if let Control::Item(i) = at {
                    if self.bin() {
                        self.command("undelete", Some(i));
                    } else if settings["SingleClickSelect"] == true {
                        return self.open(i, settings);
                    }
                }
            }
            WM_XBUTTONUP => {
                // 鼠标侧键后退直接返回上级目录
                if ((w.0 >> 16) & 0xFFFF) == 1 {
                    return self.up(settings);
                }
            }
            WM_LBUTTONUP => {
                let down = self.down.take();
                if self.thumb_grab.take().is_some() {
                    self.hover = at;
                }
                if !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                if down.is_some_and(|(button, _, _)| button == at) && self.click(at, settings) {
                    return true;
                }
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                self.down = None;
                self.thumb_grab = None;
            }
            WM_RBUTTONUP => self.context(
                match at {
                    Control::Item(i) => Some(i),
                    _ => None,
                },
                (x, y),
            ),
            WM_MOUSEWHEEL if self.rename.is_none() && self.down.is_none() => {
                let delta = (w.0 >> 16) as i16 as i32;
                if self.preview.is_some() {
                    self.step(-delta.signum() as isize);
                } else {
                    let start = self.viewport.start();
                    self.viewport.smooth_wheel(
                        delta,
                        wheel_lines(),
                        self.filtered.len(),
                        std::time::Instant::now(),
                        settings["AnimationDurationMs"].as_f64().unwrap_or(180.) as u64,
                    );
                    if self.viewport.start() != start {
                        self.focus = None;
                    }
                    self.hover = self.hit(x, y);
                }
            }
            WM_IME_STARTCOMPOSITION => self.composing = true,
            WM_IME_ENDCOMPOSITION => self.composing = false,
            WM_KEYDOWN if !self.composing && self.key(VIRTUAL_KEY(w.0 as u16), settings) => {
                return true;
            }
            WM_CHAR | WM_IME_CHAR => self.character(w.0 as u16, settings),
            _ => {}
        }
        // 从按下到抬起（或菜单关闭）保持同一帧，避免点击过程中换成另一项。
        if !self.scrolling() {
            self.viewport.pause();
        }
        if msg == WM_TIMER && !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
        false
    }
}
fn wheel_lines() -> u32 {
    let mut lines = 3u32;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some(std::ptr::addr_of_mut!(lines).cast()),
            Default::default(),
        );
    }
    lines
}
fn pressed(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    fn wait_for(panel: &mut Panel, s: &mut Value, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            panel.refresh(s);
            if panel.items.len() == count {
                break;
            }
            assert!(Instant::now() < deadline, "读取目录超时 {}", panel.error);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn file_activation_hands_the_path_to_the_launcher() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-open-{}-{}",
            std::process::id(),
            shell::now(),
        ));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("sample.txt");
        fs::write(&file, "sample").unwrap();
        let mut settings = json!({"TrackRecentDesktopTargets":true});
        let mut panel = Panel::new(HWND::default(), dir.to_str().unwrap(), &settings);
        wait_for(&mut panel, &mut settings, 1);
        let path = file.to_str().unwrap().to_owned();

        assert!(panel.open(0, &mut settings));
        assert_eq!(panel.take_open(), Some((path.clone(), true)));
        assert!(settings["RecentDesktopTargets"].is_null());

        panel.pinned = true;
        assert!(!panel.open(0, &mut settings));
        assert_eq!(panel.take_open(), Some((path, true)));
        assert!(panel.take_open().is_none());
        drop(panel);
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn warm_folder_draws_actual_icons_on_the_first_frame_with_items() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-preloaded-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.to_str().unwrap();
        for name in ["one.txt", "two.txt", "three.txt"] {
            fs::write(dir.join(name), "test").unwrap();
        }
        let mut s = json!({});
        let mut worker = Preloader::default();
        worker.request(&[path.to_owned()], &s, 1080.);
        worker.poll(Instant::now() + Duration::from_secs(1));
        assert!(worker.running());
        let deadline = Instant::now() + Duration::from_secs(8);
        while worker.running() {
            assert!(Instant::now() < deadline, "预加载线程未退出");
            std::thread::sleep(Duration::from_millis(10));
            worker.poll(Instant::now());
        }
        let mut panel = Panel::new(HWND::default(), path, &s);
        wait_for(&mut panel, &mut s, 3);
        assert!(panel.icons.is_empty());
        let c = Canvas::new(290, 246, 1.).unwrap();
        c.start();
        panel.draw(&c);
        c.end().unwrap();
        // 不调用 refresh，后台目录线程还没有机会把按需提取的结果交回界面。
        let ready = panel.icons.values().flatten().count();
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(ready, 3);
    }

    #[test]
    fn startup_order_matches_first_screen_after_sorting() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-first-view-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("sample.txt"), "test").unwrap();
        let path = dir.to_str().unwrap();
        let mut s = json!({
            "InboxFolder": path,
            "FolderViews": {path: {
                "Pinned": ["ITEM40.TXT"],
                "Arrivals": {"item42.txt": "2025", "item43.txt": "2026"}
            }}
        });
        let mut panel = Panel::new(HWND::default(), path, &s);
        wait_for(&mut panel, &mut s, 1);
        let sample = panel.items[0].clone();
        let mut items = Vec::new();
        for i in (0..48).rev() {
            let mut item = sample.clone();
            item.name = format!("item{i:02}.txt");
            item.size = i;
            item.modified = 100 - i;
            item.created = 0;
            items.push(item);
        }
        items[2].name = "type.md".into();
        items[3].folder = true;
        panel.items = Arc::new(items);
        for (mode, compact, list, height, count, second) in [
            ("arrived", false, false, 1200., 24, "item43.txt"),
            ("name", true, false, 1080., 20, "item44.txt"),
            ("size", false, true, 1080., 10, "item47.txt"),
            ("modified", true, true, 1080., 7, "item00.txt"),
            ("type", false, false, 2160., 40, "item44.txt"),
        ] {
            if mode != "arrived" {
                s["FolderViews"][path]["Sort"] = mode.into();
            }
            s["FolderCompact"] = compact.into();
            s["FolderViews"][path][list_key(!compact)] = list.into();
            panel.sort = mode.into();
            panel.refilter(&s);
            let first = FirstView::new(path, &s, height);
            let [indices, next] = first.indices(&panel.items);
            assert_eq!(indices, panel.filtered[..count]);
            assert_eq!(
                next,
                panel.filtered[count..(count * 2).min(panel.filtered.len())]
            );
            assert_eq!(panel.items[indices[0]].name, "item40.txt");
            assert_eq!(panel.items[indices[1]].name, second);
            if mode == "type" {
                assert_eq!(panel.items[indices[2]].name, "type.md");
            }
        }
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fit_follows_filter_view_and_subfolder_without_losing_footer_controls() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-fit-{}-{}",
            std::process::id(),
            shell::now()
        ));
        let sub = dir.join("子目录");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("文档.txt"), "test").unwrap();
        fs::write(dir.join("报告.txt"), "test").unwrap();
        let mut settings = json!({});
        let mut panel = Panel::new(HWND::default(), dir.to_str().unwrap(), &settings);
        let draw = |p: &mut Panel, expected: f32| {
            let dpi = 1.25;
            let height = p.fitted_height(1080.);
            assert_eq!(height, expected);
            let c = Canvas::new(
                (p.width() * dpi).round() as i32,
                (height * dpi).round() as i32,
                dpi,
            )
            .unwrap();
            c.start();
            p.draw(&c);
            c.end().unwrap();
            if p.preview.is_none() {
                assert!(p.hit(28., c.h - 25.) == Control::Select);
                assert!(p.hit(c.w - 32., c.h - 25.) == Control::More);
                assert_eq!(p.zones()[0].0.bottom, c.dib.size.cy);
            }
        };
        // 未收到首个目录快照时不占满全部可用空间。
        draw(&mut panel, 246.);
        wait_for(&mut panel, &mut settings, 2);
        draw(&mut panel, 246.);
        let child = panel.filtered[0];
        let file = panel.filtered[1];
        assert!(panel.hit(54., TOP + 15.) == Control::Item(child));
        assert!(panel.hit(130., TOP + 15.) == Control::Item(file));
        panel.click(Control::View, &mut settings);
        draw(&mut panel, 250.);
        panel.query = "报告".into();
        panel.reset_filter(&settings);
        draw(&mut panel, 204.);
        assert!(panel.hit(60., TOP + 18.) == Control::Item(file));
        panel.select(file, false, false);
        panel.start_rename(file);
        draw(&mut panel, 204.);
        assert!(panel.selected.contains(&file));
        panel.cancel_input(&settings);
        panel.preview = Some(file);
        draw(&mut panel, Viewport::long_height(1080.));
        assert!(!panel.up(&settings));
        draw(&mut panel, 204.);
        panel.query = "空结果".into();
        panel.reset_filter(&settings);
        draw(&mut panel, 246.);
        panel.cancel_input(&settings);
        assert!(!panel.open(child, &mut settings));
        wait_for(&mut panel, &mut settings, 1);
        draw(&mut panel, 246.);
        assert!(!panel.up(&settings));
        wait_for(&mut panel, &mut settings, 2);
        draw(&mut panel, 250.);
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folder_search_views_and_drop_zones() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-panel-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("项目")).unwrap();
        fs::write(dir.join("设置向导.md"), "测试").unwrap();
        fs::write(dir.join("秋叶.jpg"), "").unwrap();
        let path = dir.to_str().unwrap();
        let mut s = json!({"FolderViews":{},"InboxFolder":path, "FolderCompact":true});
        let mut panel = Panel::new(HWND::default(), path, &s);
        wait_for(&mut panel, &mut s, 3);
        panel.query = "szxd".into();
        panel.reset_filter(&s);
        assert_eq!(panel.filtered.len(), 1);
        panel.cancel_input(&s);
        panel.kind = 2;
        panel.reset_filter(&s);
        assert_eq!(panel.filtered.len(), 1);
        panel.kind = 0;
        panel.reset_filter(&s);
        let c = Canvas::new(636, 720, 1.5).unwrap();
        c.start();
        c.fill(0., 0., 424., 480., 19., c.bg);
        panel.draw(&c);
        c.end().unwrap();
        assert_eq!(panel.zones().len(), 2);
        assert_eq!(panel.zones()[0].0.right, 636);
        assert_eq!(panel.zones()[1].1, dir.join("项目").to_str().unwrap());
        panel.click(Control::View, &mut s);
        assert_eq!(s["FolderViews"][path]["ListView"], true);
        fs::write(dir.join("新增.txt"), "test").unwrap();
        wait_for(&mut panel, &mut s, 4);
        assert!(s["FolderViews"][path]["Arrivals"]["新增.txt"].is_string());
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn context_menu_swallows_outside_clicks_and_keeps_selection_and_scroll() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-menu-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        for i in 0..24 {
            fs::write(dir.join(format!("文档{i:02}.txt")), "test").unwrap();
        }
        let mut s = json!({});
        let mut panel = Panel::new(HWND::default(), dir.to_str().unwrap(), &s);
        wait_for(&mut panel, &mut s, 24);
        let c = Canvas::new(495, 720, 1.5).unwrap();
        let draw = |p: &mut Panel| {
            c.start();
            p.draw(&c);
            c.end().unwrap();
        };
        panel.viewport.wheel(-120, 2, 24);
        let start = panel.viewport.start();
        assert_eq!(start, 8);
        panel.select(panel.filtered[start], false, false);
        panel.select(panel.filtered[start + 1], false, true);
        let selection = panel.selected.clone();
        let mut send = |p: &mut Panel, msg, w, x, y| {
            assert!(!p.event(msg, WPARAM(w), LPARAM(0), x, y, &mut s));
        };
        draw(&mut panel);
        send(&mut panel, WM_RBUTTONUP, 0, 50., 120.);
        assert!(panel.menu.is_some() && panel.pinned());
        draw(&mut panel);
        assert!(panel.zones().is_empty());
        send(&mut panel, WM_MOUSEWHEEL, 120 << 16, 50., 120.);
        send(&mut panel, WM_LBUTTONDOWN, 0, 2., 2.);
        send(&mut panel, WM_LBUTTONUP, 0, 2., 2.);
        assert!(panel.menu.is_none() && !panel.pinned());
        assert_eq!(panel.viewport.start(), start);
        assert_eq!(panel.selected, selection);
        draw(&mut panel);
        assert_eq!(panel.zones().len(), 1);
        send(&mut panel, WM_KEYDOWN, VK_APPS.0 as usize, 0., 0.);
        assert!(panel.menu.is_some());
        send(&mut panel, WM_KEYDOWN, VK_ESCAPE.0 as usize, 0., 0.);
        assert!(panel.menu.is_none());
        assert_eq!(panel.selected, selection);
        panel.filters();
        send(&mut panel, WM_KEYDOWN, VK_END.0 as usize, 0., 0.);
        send(&mut panel, WM_KEYDOWN, VK_RETURN.0 as usize, 0., 0.);
        assert_eq!(panel.days, 30);
        assert!(panel.menu.is_none());
        panel.sort_menu();
        send(&mut panel, WM_KEYDOWN, VK_END.0 as usize, 0., 0.);
        send(&mut panel, WM_KEYDOWN, VK_RETURN.0 as usize, 0., 0.);
        assert_eq!(panel.sort, "type");
        assert!(panel.menu.is_none());
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reload_after_menu_keeps_unchanged_icons_and_selection_by_identity() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-selection-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        for i in 0..20 {
            fs::write(dir.join(format!("文档{i:02}.txt")), "test").unwrap();
        }
        let mut s = json!({});
        let mut panel = Panel::new(HWND::default(), dir.to_str().unwrap(), &s);
        wait_for(&mut panel, &mut s, 20);
        let rev = panel.revision;
        let first = panel.filtered[0];
        panel.select(first, false, false);
        panel.step(1);
        panel.select(panel.filtered[10], true, false);
        assert_eq!(panel.selected.len(), 11);
        panel.select(panel.filtered[8], true, false);
        assert_eq!(panel.selected.len(), 9);
        panel.select(panel.filtered[15], false, true);
        panel.select(panel.filtered[17], true, true);
        assert_eq!(panel.selected.len(), 12);

        // 同一目录快照再次到达时不递增版本，已经排队的图标仍然返回。
        panel.jobs.send(Job::Reload).unwrap();
        panel.jobs.send(Job::Icons(rev, vec![first])).unwrap();
        let reply = panel.events.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(matches!(reply, Update::Icon(r, i, false, _) if r == rev && i == first));
        panel.icons.insert(first, None);
        panel.preview = Some(first);
        let mut entries = panel.items.as_ref().clone();
        entries[panel.filtered[15]].size += 1;
        entries.reverse();
        panel.replace_items(Arc::new(entries));
        panel.refilter(&s);
        assert_eq!(panel.selected.len(), 11);
        assert!(panel.icons.contains_key(&panel.filtered[0]));
        assert_eq!(panel.preview, Some(panel.filtered[0]));
        assert!(panel.selected.contains(&panel.filtered[0]));
        assert!(!panel.selected.contains(&panel.filtered[15]));
        assert!(panel.anchor.is_none());
        assert_eq!(panel.focus, Some(panel.filtered[17]));
        panel.preview = None;
        let index = panel.filtered[0];
        panel.down = Some((Control::Item(index), 45., TOP + 10.));
        assert!(!panel.event(WM_MOUSEMOVE, WPARAM(1), LPARAM(0), 58., TOP + 10., &mut s));
        let drag = panel.take_drag().expect("拖放应交给窗口消息循环");
        assert_eq!(drag.items.len(), panel.selected.len());
        assert!(drag.items.contains(&panel.items[index]));
        assert!(panel.take_drag().is_none());
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mid_scroll_click_menu_and_drop_zones_follow_the_painted_page() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-page-motion-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        for i in 0..41 {
            fs::create_dir(dir.join(format!("项目{i:02}"))).unwrap();
        }
        let mut s = json!({"FolderCompact":true, "AnimationDurationMs":180});
        let mut panel = Panel::new(HWND::default(), dir.to_str().unwrap(), &s);
        wait_for(&mut panel, &mut s, 41);
        let c = Canvas::new(530, 600, 1.25).unwrap();
        let draw = |p: &mut Panel| {
            c.start();
            p.draw(&c);
            c.end().unwrap();
        };
        draw(&mut panel);
        panel.click(Control::Select, &mut s);
        let (x, y) = (45., TOP + 15.);
        let now = Instant::now();
        panel.viewport.smooth_wheel(-120, 3, 41, now, 180);
        assert!(panel.advance_scroll(now + Duration::from_millis(50), x, y));
        draw(&mut panel);
        let item = panel.filtered[5];
        assert!(panel.hover == Control::Item(item) && panel.hit(x, y) == Control::Item(item));
        assert_eq!(panel.requested, panel.filtered[5..30]);
        assert_eq!(panel.zones.len(), 26);
        assert_eq!(panel.zones[1].0.top, 129);
        assert_eq!(panel.zones.last().unwrap().0.bottom, 531);
        assert!(
            panel.zones[1..]
                .iter()
                .all(|(r, _)| r.top >= 129 && r.bottom <= 531 && r.top < r.bottom)
        );

        // 按住时间超过完整过渡时长，松开后仍只选中按下时显示的条目。
        panel.event(WM_LBUTTONDOWN, WPARAM(1), LPARAM(0), x, y, &mut s);
        let later = now + Duration::from_secs(2);
        assert!(!panel.scrolling() && !panel.advance_scroll(later, x, y));
        panel.event(WM_LBUTTONUP, WPARAM(0), LPARAM(0), x, y, &mut s);
        assert_eq!(panel.selected, HashSet::from([item]));
        assert!(panel.scrolling() && !panel.advance_scroll(later, x, y));
        panel.event(
            WM_KEYDOWN,
            WPARAM(VK_APPS.0 as usize),
            LPARAM(0),
            x,
            y,
            &mut s,
        );
        let (anchor, _, _) = panel.menu_layout().unwrap();
        assert_eq!(anchor.1, TOP);
        assert!(!panel.scrolling() && !panel.advance_scroll(later + Duration::from_secs(1), x, y));
        panel.event(
            WM_KEYDOWN,
            WPARAM(VK_ESCAPE.0 as usize),
            LPARAM(0),
            x,
            y,
            &mut s,
        );
        assert!(panel.menu_layout().is_none() && panel.scrolling());
        assert!(!panel.advance_scroll(later + Duration::from_secs(2), x, y));
        assert!(panel.advance_scroll(later + Duration::from_secs(3), x, y));
        assert!(panel.hit(x, y) == Control::Item(panel.filtered[20]));

        s["AnimationDurationMs"] = json!(0.0);
        panel.event(WM_MOUSEWHEEL, WPARAM(120 << 16), LPARAM(0), x, y, &mut s);
        assert!(!panel.scrolling());
        assert!(panel.hit(x, y) == Control::Item(panel.filtered[0]));
        drop(panel);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tall_grid_tracks_scroll_hit_selection_and_folder_drop_at_fractional_dpi() {
        let dir = std::env::temp_dir().join(format!(
            "YukiDesk-scroll-{}-{}",
            std::process::id(),
            shell::now()
        ));
        fs::create_dir(&dir).unwrap();
        for i in 0..51 {
            fs::create_dir(dir.join(format!("项目{i:02}"))).unwrap();
        }
        let path = dir.to_str().unwrap();
        let mut s = json!({"FolderViews":{path:{"ListView":false}}});
        let mut panel = Panel::new(HWND::default(), path, &s);
        wait_for(&mut panel, &mut s, 51);
        let height = Panel::height(path, &s, 1200.);
        assert_eq!(height, 662.);
        assert_eq!(Panel::height(path, &s, 425.), COMPACT);
        assert_eq!(Panel::height(BIN, &s, 1080.), COMPACT);
        let c = Canvas::new(413, (height * 1.25).round() as _, 1.25).unwrap();
        let draw = |panel: &mut Panel| {
            c.start();
            panel.draw(&c);
            c.end().unwrap();
        };
        draw(&mut panel);
        assert!(panel.viewport.scroll && !panel.viewport.list);
        assert_eq!(panel.viewport.columns(), 4);
        assert_eq!(panel.viewport.cell_width(), 76.);
        assert_eq!(panel.zones().len(), 25);
        assert!(panel.hit(30., height - 22.) == Control::Select);
        assert!(panel.hit(296., height - 22.) == Control::More);
        assert!(panel.hit(323., 105.) == Control::Scroll);
        panel.click(Control::Select, &mut s);
        panel.click(panel.hit(80., 119.), &mut s);
        let selected = panel.filtered[0];
        assert!(panel.selected.contains(&selected));
        panel.viewport.wheel(-30, 3, 51);
        assert_eq!(panel.viewport.start(), 0);
        panel.viewport.wheel(-30, 3, 51);
        assert_eq!(panel.viewport.start(), 4);
        draw(&mut panel);
        assert!(panel.hit(80., 119.) == Control::Item(panel.filtered[4]));
        assert_eq!(panel.zones[1].1, dir.join("项目04").to_str().unwrap());
        assert_eq!(panel.zones[1].0.top, 129);
        assert!(panel.selected.contains(&selected));
        panel.key(VK_END, &mut s);
        draw(&mut panel);
        assert_eq!(panel.viewport.start(), 28);
        assert_eq!(panel.focus, Some(panel.filtered[50]));
        assert_eq!(
            panel.zones.last().unwrap().1,
            dir.join("项目50").to_str().unwrap()
        );
        panel.viewport.drag(-80., 51);
        assert_eq!(panel.viewport.start(), 0);
        panel.key(VK_HOME, &mut s);
        panel.click(Control::View, &mut s);
        draw(&mut panel);
        assert!(panel.viewport.list);
        assert_eq!(panel.viewport.capacity(), 11);
        assert_eq!(panel.zones.len(), 12);
        panel.viewport.wheel(-120, 3, 51);
        assert_eq!(panel.viewport.start(), 2);
        assert!(panel.hit(30., TOP + 10.) == Control::Item(panel.filtered[2]));
        panel.query = "项目50".into();
        panel.reset_filter(&s);
        draw(&mut panel);
        assert_eq!(panel.viewport.start(), 0);
        assert_eq!(panel.filtered.len(), 1);
        assert_eq!(panel.zones.len(), 2);
        assert!(panel.viewport.thumb(1).is_none());
        drop(panel);
        s["FolderCompact"] = true.into();
        assert_eq!(Panel::height(path, &s, 1200.), COMPACT);
        let mut compact = Panel::new(HWND::default(), path, &s);
        assert!(!compact.viewport.list && !compact.viewport.scroll);
        compact.viewport.wheel(-120, 3, 51);
        assert_eq!(compact.viewport.start(), 20);
        compact.viewport.page(2, 51);
        assert_eq!(compact.viewport.start(), 40);
        drop(compact);
        fs::remove_dir_all(dir).unwrap();
    }
}
