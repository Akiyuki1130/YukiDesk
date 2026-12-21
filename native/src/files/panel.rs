use super::shell::{Image, Item, Job, Update};
use super::*;
use crate::draw::Canvas;
use serde_json::json;
use std::sync::Arc;
use std::{
    collections::HashMap,
    sync::mpsc::{Receiver, Sender},
};
use windows::{
    Win32::{
        Graphics::Gdi::InvalidateRect,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, w},
};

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
    Item(usize),
    None,
}

pub struct Panel {
    hwnd: HWND,
    root: String,
    path: String,
    jobs: Sender<Job>,
    events: Receiver<Update>,
    revision: u64,
    items: Arc<Vec<Item>>,
    filtered: Vec<usize>,
    selected: HashSet<usize>,
    focus: Option<usize>,
    selecting: bool,
    query: String,
    typing: bool,
    replace_text: bool,
    rename: Option<(usize, String)>,
    page: usize,
    list: bool,
    pinned: bool,
    pins: HashSet<String>,
    sort: String,
    kind: usize,
    days: u64,
    copy: bool,
    inbox: bool,
    newest: bool,
    error: String,
    hover: Control,
    down: Option<(Control, f32, f32)>,
    zones: Vec<(RECT, String)>,
    icons: HashMap<usize, Option<Image>>,
    preview: Option<usize>,
    preview_image: Option<Image>,
    high_surrogate: Option<u16>,
}

impl Panel {
    pub fn new(hwnd: HWND, path: &str, settings: &Value) -> Self {
        let (jobs, events) = shell::watch(path.to_owned());
        let view = &settings["FolderViews"][path];
        let inbox = settings["InboxFolder"]
            .as_str()
            .is_some_and(|p| p.eq_ignore_ascii_case(path));
        Self {
            hwnd,
            root: path.into(),
            path: path.into(),
            jobs,
            events,
            revision: 0,
            items: Arc::new(vec![]),
            filtered: vec![],
            selected: HashSet::new(),
            focus: None,
            selecting: false,
            query: String::new(),
            typing: false,
            replace_text: false,
            rename: None,
            page: 0,
            list: path == BIN || view["ListView"].as_bool().unwrap_or(false),
            pinned: false,
            pins: strings(&view["Pinned"]).map(str::to_lowercase).collect(),
            sort: view["Sort"]
                .as_str()
                .unwrap_or(if inbox { "arrived" } else { "name" })
                .into(),
            kind: 0,
            days: 0,
            copy: settings["CopyOnFolderDrop"].as_bool().unwrap_or(false),
            inbox,
            newest: settings["RecycleNewestFirst"].as_bool().unwrap_or(true),
            error: String::new(),
            hover: Control::None,
            down: None,
            zones: vec![],
            icons: HashMap::new(),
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
        self.pinned || self.rename.is_some() || self.down.is_some()
    }
    pub fn zones(&self) -> Vec<(RECT, String)> {
        self.zones.clone()
    }
    fn bin(&self) -> bool {
        self.path == BIN
    }
    fn capacity(&self) -> usize {
        if self.list { 7 } else { 20 }
    }
    fn pages(&self) -> usize {
        self.filtered.len().div_ceil(self.capacity()).max(1)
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
        self.filtered = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.modified >= cutoff
                    && (self.days != 1
                        || (item.modified != 0 && shell::local_day(item.modified) == today))
                    && kind_matches(item, self.kind)
                    && (matches(&item.name, &self.query)
                        || (self.bin() && matches(&item.path, &self.query)))
            })
            .map(|(i, _)| i)
            .collect();
        let arrivals = &settings["FolderViews"][&self.path]["Arrivals"];
        let bin = self.bin();
        let sort = self.sort.as_str();
        self.filtered.sort_by_cached_key(|&i| {
            let item = &self.items[i];
            let name = item.name.to_lowercase();
            let pinned = self.pins.contains(&name);
            let order = match sort {
                _ if bin => {
                    if self.newest {
                        u64::MAX - item.modified
                    } else {
                        0
                    }
                }
                "modified" => u64::MAX - item.modified,
                "size" => u64::MAX - item.size,
                "type" | "arrived" => 0,
                _ => u64::from(!item.folder),
            };
            let suffix = if sort == "type" && !item.folder {
                extension(&name).to_string()
            } else {
                String::new()
            };
            let arrival = if self.inbox && sort == "arrived" {
                arrivals[&item.name].as_str().unwrap_or("")
            } else {
                ""
            };
            (!pinned, order, std::cmp::Reverse(arrival), suffix, name)
        });
        self.page = self.page.min(self.pages() - 1);
    }

    pub fn refresh(&mut self, settings: &mut Value) -> bool {
        if self.down.is_some() || self.rename.is_some() {
            return false;
        }
        let mut changed = false;
        while let Ok(update) = self.events.try_recv() {
            changed = true;
            match update {
                Update::Entries(rev, items) => {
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
                            && a.len() > 100
                        {
                            let mut ordered: Vec<_> = std::mem::take(a).into_iter().collect();
                            ordered.sort_by(|(_, l), (_, r)| r.as_str().cmp(&l.as_str()));
                            a.extend(ordered.into_iter().take(100));
                        }
                    }
                    self.items = items;
                    self.revision = rev;
                    self.hover = Control::None;
                    self.error.clear();
                    self.icons.clear();
                    self.selected.clear();
                    self.focus = None;
                    self.preview = None;
                    self.preview_image = None;
                    self.refilter(settings);
                }
                Update::Error(e) => {
                    self.error = e;
                    self.hover = Control::None;
                    self.selected.clear();
                    self.focus = None;
                    self.items = Arc::new(vec![]);
                    self.filtered.clear();
                    self.preview = None;
                    self.preview_image = None;
                    self.icons.clear();
                    self.page = 0;
                }
                Update::Icon(rev, i, preview, image) if rev == self.revision => {
                    if preview {
                        if self.preview == Some(i) {
                            self.preview_image = image
                        }
                    } else {
                        self.icons.insert(i, image);
                    }
                }
                _ => {}
            }
        }
        changed
    }

    fn hit(&self, x: f32, y: f32) -> Control {
        if x < 14. || x >= 410. {
            return Control::None;
        }
        if (10.0..52.).contains(&y) {
            return if x < 50. {
                Control::Up
            } else if x >= 372. {
                Control::Browse
            } else if self.preview.is_some() {
                Control::None
            } else if x >= 334. {
                Control::View
            } else if x >= 296. {
                Control::Pin
            } else {
                Control::None
            };
        }
        if (435.0..473.).contains(&y) {
            return if x >= 374. {
                Control::Next
            } else if (302. ..338.).contains(&x) {
                Control::Previous
            } else if self.preview.is_some() {
                Control::None
            } else if x < 82. {
                Control::Select
            } else if (250. ..294.).contains(&x) {
                Control::More
            } else {
                Control::None
            };
        }
        if self.preview.is_some() {
            return Control::None;
        }
        if (56.0..94.).contains(&y) {
            return if x >= 372. {
                Control::Filter
            } else if x >= 334. {
                Control::Sort
            } else if x >= 290. && (!self.query.is_empty() || self.rename.is_some()) {
                Control::Clear
            } else {
                Control::Search
            };
        }
        if (103.0..425.).contains(&y) {
            let slot = if self.list {
                ((y - 103.) / 46.) as usize
            } else {
                ((y - 103.) / 80.5) as usize * 5 + ((x - 14.) / 79.2) as usize
            };
            if let Some(&i) = self.filtered.get(self.page * self.capacity() + slot) {
                return Control::Item(i);
            }
        }
        Control::None
    }

    pub fn draw(&mut self, c: &Canvas) {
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
            if preview.is_some() { 315. } else { 234. },
            36.,
            16.,
            c.fg,
            true,
        );
        button(Control::Browse, "\u{e8a7}", 374., 13., false);
        button(Control::Previous, "\u{e76b}", 302., 436., false);
        button(Control::Next, "\u{e76c}", 374., 436., false);
        if let Some(i) = preview {
            c.fill(16., 58., 392., 342., 15., c.card);
            if let Some(image) = &self.preview_image {
                let scale = (374. / image.w as f32).min(324. / image.h as f32);
                let (w, h) = (image.w as f32 * scale, image.h as f32 * scale);
                c.image(
                    &image.bytes,
                    image.w,
                    image.h,
                    (424. - w) * 0.5,
                    58. + (342. - h) * 0.5,
                    w,
                    h,
                );
            } else {
                c.center(
                    "预览 · 按 Enter 打开原文件",
                    16.,
                    58.,
                    392.,
                    342.,
                    13.,
                    c.sub,
                    false,
                );
            }
            let item = &self.items[i];
            c.text(
                &format!("{}    {}", size(item.size), shell::date(item.modified)),
                20.,
                427.,
                270.,
                42.,
                13.,
                c.sub,
                false,
            );
            return;
        }
        self.zones.push((rect(0., 0., c.w, c.h), self.path.clone()));
        button(Control::Pin, "\u{e718}", 296., 13., self.pinned);
        button(
            Control::View,
            if self.list { "\u{e80a}" } else { "\u{e8fd}" },
            335.,
            13.,
            false,
        );
        c.fill(
            16.,
            56.,
            310.,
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
        let text = if self.typing && !self.replace_text {
            // 仅末尾输入时始终显示光标附近的文本，不让长名称遮住正在键入的字符。
            let tail = query
                .chars()
                .rev()
                .take(16)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            format!("{tail}│")
        } else if query.is_empty() {
            "搜索名称或拼音首字母".into()
        } else {
            query.into()
        };
        if self.typing && self.replace_text {
            c.tint(52., 61., 232., 27., 5., c.accent, 0.18);
        }
        c.text(
            &text,
            55.,
            56.,
            235.,
            37.,
            13.,
            if query.is_empty() { c.sub } else { c.fg },
            false,
        );
        if !query.is_empty() {
            button(Control::Clear, "\u{e711}", 290., 57., false);
        }
        button(Control::Sort, "\u{e8cb}", 335., 57., false);
        button(
            Control::Filter,
            "\u{e71c}",
            374.,
            57.,
            self.kind != 0 || self.days != 0,
        );
        if self.filtered.is_empty() {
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
                195.,
                424.,
                58.,
                35.,
                c.sub,
            );
            c.center(&hint, 22., 253., 380., 36., 13., c.sub, false);
        }
        let cap = self.capacity();
        if self.icons.len() > 96 {
            self.icons.clear();
        }
        for (slot, &i) in self
            .filtered
            .iter()
            .skip(self.page * cap)
            .take(cap)
            .enumerate()
        {
            let item = &self.items[i];
            let (x, y, w, h) = if self.list {
                (15., 103. + slot as f32 * 46., 394., 44.)
            } else {
                (
                    15. + (slot % 5) as f32 * 79.2,
                    103. + (slot / 5) as f32 * 80.5,
                    77.,
                    78.,
                )
            };
            if item.folder && !self.bin() {
                self.zones.push((rect(x, y, w, h), item.path.clone()));
            }
            let active = self.selected.contains(&i) || self.focus == Some(i);
            if self.hover == Control::Item(i) || active {
                c.fill(x, y, w, h, 10., if active { soft } else { c.card });
            }
            let (ix, iy, side) = if self.list {
                (x + 7., y + 7., 30.)
            } else {
                (x + 19., y + 6., 39.)
            };
            if let Some(Some(image)) = self.icons.get(&i) {
                c.image(&image.bytes, image.w, image.h, ix, iy, side, side);
            } else {
                if let std::collections::hash_map::Entry::Vacant(e) = self.icons.entry(i) {
                    e.insert(None);
                    let _ = self.jobs.send(Job::Image(self.revision, i, false));
                }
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
            if self.list {
                c.text(
                    &trim(&item.name, 30),
                    x + 49.,
                    y + 1.,
                    225.,
                    23.,
                    13.,
                    c.fg,
                    false,
                );
                let info = if self.bin() {
                    trim(&item.path, 40)
                } else if item.folder {
                    "文件夹".into()
                } else {
                    size(item.size)
                };
                c.text(&info, x + 49., y + 22., 265., 20., 11., c.sub, false);
                c.text(
                    &shell::date(item.modified),
                    x + 286.,
                    y,
                    105.,
                    42.,
                    11.,
                    c.sub,
                    false,
                );
            } else {
                c.center(&item.name, x + 1., y + 47., w - 2., 26., 12., c.fg, false);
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
        c.fill(17., 429., 390., 1., 0., c.line);
        c.fill(16., 439., 63., 28., 12., soft);
        c.center(
            if self.selecting { "完成" } else { "多选" },
            16.,
            439.,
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
            format!("共 {} 项", self.filtered.len())
        } else {
            format!(
                "{} 项  ·  拖入{}",
                self.filtered.len(),
                if self.copy { "复制" } else { "移动" }
            )
        };
        c.text(&status, 90., 436., 164., 34., 12., c.sub, false);
        button(Control::More, "\u{e712}", 256., 436., false);
        c.center(
            &format!("{}/{}", self.page + 1, self.pages()),
            325.,
            436.,
            58.,
            34.,
            11.,
            c.sub,
            false,
        );
    }

    fn error(&self, text: &str) {
        unsafe {
            MessageBoxW(
                Some(self.hwnd),
                &HSTRING::from(text),
                w!("YukiDesk"),
                MB_ICONWARNING | MB_OK,
            );
        }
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
        if !shell::open(self.hwnd, &path) {
            self.error("无法打开文件。请检查文件是否仍存在。");
            return false;
        }
        if settings["TrackRecentDesktopTargets"] == true {
            let mut recent: Vec<_> = strings(&settings["RecentDesktopTargets"])
                .filter(|s| !s.eq_ignore_ascii_case(&path))
                .take(19)
                .map(str::to_owned)
                .collect();
            recent.insert(0, path);
            settings["RecentDesktopTargets"] = json!(recent);
        }
        !self.pinned
    }

    fn command(&mut self, verb: &str, index: Option<usize>) {
        let items: Vec<_> = match index {
            Some(i) if !self.selected.contains(&i) => vec![&self.items[i]],
            _ => self.selected.iter().map(|&i| &self.items[i]).collect(),
        };
        let path = if verb == "paste" && items.len() == 1 && items[0].folder && index.is_some() {
            &items[0].path
        } else {
            &self.path
        };
        if items.is_empty() && !matches!(verb, "paste" | "empty") {
            return;
        }
        let result = if verb == "drag" {
            shell::drag(self.hwnd, &items, self.bin())
        } else {
            shell::command(self.hwnd, &items, path, verb)
        };
        if let Err(err) = result {
            if err.code().0 as u32 != 0x800704c7 {
                self.error(&format!("操作未完成\n{}", err.message()));
            }
        } else if !matches!(verb, "copy" | "cut" | "properties") {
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
        if self.items[i].folder || self.bin() {
            return;
        }
        self.preview = Some(i);
        self.preview_image = None;
        let _ = self.jobs.send(Job::Image(self.revision, i, true));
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
                    self.page = j / self.capacity();
                    self.preview(self.filtered[j]);
                    break;
                }
            }
        } else {
            self.page = self.page.saturating_add_signed(delta).min(self.pages() - 1);
            self.focus = None;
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
    fn context(&mut self, index: Option<usize>, settings: &mut Value) {
        if self.preview.is_some() || self.rename.is_some() {
            return;
        }
        let bin = self.bin();
        let batch = !self.selected.is_empty() && index.is_none_or(|i| self.selected.contains(&i));
        if batch || bin {
            let options = if batch || index.is_some() {
                if bin {
                    vec!["还原", "复制", "永久删除", "更多选项"]
                } else {
                    vec!["剪切", "复制", "删除", "更多选项"]
                }
            } else {
                vec!["打开回收站", "重新读取", "清空回收站"]
            };
            let choice = shell::menu(self.hwnd, &options);
            if bin && !batch && index.is_none() {
                match choice {
                    1 => {
                        shell::open(self.hwnd, BIN);
                    }
                    2 => {
                        let _ = self.jobs.send(Job::Reload);
                    }
                    3 => empty_bin(self.hwnd),
                    _ => {}
                }
            } else {
                match choice {
                    1 => self.command(if bin { "undelete" } else { "cut" }, index),
                    2 => self.command("copy", index),
                    3 => self.command("delete", index),
                    4 => self.command("menu", index),
                    _ => {}
                }
            }
        } else if let Some(i) = index {
            let item = &self.items[i];
            let pin = self.is_pin(i);
            let choice = shell::menu(
                self.hwnd,
                &[
                    "打开",
                    if item.folder { "" } else { "快速预览" },
                    if pin { "取消置顶" } else { "置顶" },
                    "固定到常用项",
                    "复制",
                    "剪切",
                    "粘贴",
                    "重命名",
                    "删除",
                    "更多 Windows 选项",
                    "在资源管理器中定位",
                ],
            );
            match choice {
                1 => {
                    shell::open(self.hwnd, &item.path);
                }
                2 => self.preview(i),
                3 => {
                    let key = item.name.to_lowercase();
                    if pin {
                        self.pins.remove(&key);
                    } else {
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
                4 => add_favorite(&item.path, settings),
                5 => self.command("copy", Some(i)),
                6 => self.command("cut", Some(i)),
                7 => self.command("paste", Some(i)),
                8 => self.start_rename(i),
                9 => self.command("delete", Some(i)),
                10 => self.command("menu", Some(i)),
                11 if shell::reveal(item).is_err() => self.error("无法在资源管理器中定位该项目。"),
                _ => {}
            }
        } else {
            match shell::menu(
                self.hwnd,
                &[
                    "粘贴",
                    "重新读取",
                    "固定到常用项",
                    "在资源管理器中打开",
                    "全选",
                ],
            ) {
                1 => self.command("paste", None),
                2 => {
                    let _ = self.jobs.send(Job::Reload);
                }
                3 => add_favorite(&self.path, settings),
                4 => {
                    shell::open(self.hwnd, &self.path);
                }
                5 => {
                    self.selecting = true;
                    self.selected = self.filtered.iter().copied().collect();
                }
                _ => {}
            }
        }
    }

    fn filters(&mut self, settings: &mut Value) {
        let mut opts: Vec<_> = CATEGORIES.iter().map(|(name, _)| *name).collect();
        opts.extend(["不限时间", "今天", "最近 7 天", "最近 30 天"]);
        let choice = shell::menu(self.hwnd, &opts);
        if choice == 0 {
            return;
        }
        if choice > CATEGORIES.len() {
            self.days = [0, 1, 7, 30][choice - CATEGORIES.len() - 1]
        } else {
            self.kind = choice - 1;
        }
        self.reset_filter(settings);
    }
    fn sort_menu(&mut self, settings: &mut Value) {
        if self.bin() {
            let choice = shell::menu(self.hwnd, &["最近删除", "按名称排序"]);
            if choice == 0 {
                return;
            }
            self.newest = choice == 1;
            settings["RecycleNewestFirst"] = self.newest.into();
        } else {
            let choice = shell::menu(
                self.hwnd,
                &[
                    "名称",
                    "最近修改",
                    "从大到小",
                    "文件类型",
                    if self.inbox {
                        "最近拖入或新增"
                    } else {
                        ""
                    },
                ],
            );
            if choice == 0 {
                return;
            }
            self.sort = ["name", "modified", "size", "type", "arrived"][choice - 1].to_string();
            safe_view(settings, &self.path)["Sort"] = self.sort.clone().into();
        }
        self.reset_filter(settings);
    }
    fn reset_filter(&mut self, settings: &Value) {
        self.selected.clear();
        self.focus = None;
        self.page = 0;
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
                if shell::open(self.hwnd, path) {
                    return !self.pinned;
                }
            }
            Control::View => {
                self.list = !self.list;
                if !self.bin() {
                    safe_view(settings, &self.path)["ListView"] = self.list.into();
                }
                self.page = 0;
            }
            Control::Clear => self.cancel_input(settings),
            Control::Previous => self.step(-1),
            Control::Next => self.step(1),
            Control::Select => {
                self.selecting = !self.selecting;
                self.selected.clear();
                self.focus = None;
            }
            Control::More => self.context(None, settings),
            Control::Filter => self.filters(settings),
            Control::Sort => self.sort_menu(settings),
            Control::Item(i) => {
                let ctrl = pressed(VK_CONTROL);
                let shift = pressed(VK_SHIFT);
                if self.selecting || ctrl || shift {
                    self.selecting = true;
                    if shift
                        && let Some(anchor) = self.focus
                        && let Some(a) = self.filtered.iter().position(|&j| j == anchor)
                        && let Some(b) = self.filtered.iter().position(|&j| j == i)
                    {
                        self.selected.extend(&self.filtered[a.min(b)..=a.max(b)]);
                    } else if !self.selected.insert(i) {
                        self.selected.remove(&i);
                    }
                    self.focus = Some(i);
                } else if self.bin() {
                    self.focus = Some(i);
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
                    if let Some((i, name)) = &self.rename {
                        if shell::rename(self.hwnd, &self.items[*i], name).is_err() {
                            self.error("无法重命名，请检查名称或权限。");
                        } else {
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
        match key {
            VK_ESCAPE if self.selecting => {
                self.selecting = false;
                self.selected.clear();
                self.focus = None;
            }
            VK_ESCAPE if !self.query.is_empty() => self.cancel_input(settings),
            VK_ESCAPE => return true,
            VK_F if ctrl => self.typing = true,
            VK_A if ctrl => {
                self.selecting = true;
                self.selected = self.filtered.iter().copied().collect();
            }
            VK_C if ctrl => self.command("copy", index),
            VK_X if ctrl && !self.bin() => self.command("cut", index),
            VK_V if ctrl && !self.bin() => self.command("paste", None),
            VK_DELETE => self.command("delete", index),
            VK_F2 => {
                if let Some(i) = index {
                    self.start_rename(i)
                }
            }
            VK_F5 => {
                let _ = self.jobs.send(Job::Reload);
            }
            VK_APPS => self.context(index, settings),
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
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                let step = if self.list { 1 } else { 5 };
                let delta = match key {
                    VK_LEFT => -1,
                    VK_RIGHT => 1,
                    VK_UP => -step,
                    _ => step,
                };
                let current = index.and_then(|i| self.filtered.iter().position(|&j| j == i));
                let next = current
                    .map(|n| n.saturating_add_signed(delta))
                    .unwrap_or(self.page * self.capacity())
                    .min(self.filtered.len().saturating_sub(1));
                self.focus = self.filtered.get(next).copied();
                self.page = next / self.capacity();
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
                if let Some((Control::Item(i), px, py)) = self.down
                    && ((x - px).abs() > 5. || (y - py).abs() > 5.)
                {
                    self.down = None;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    if w.0 & 1 != 0 {
                        self.command("drag", Some(i));
                    }
                }
                if self.hover == at {
                    return false;
                }
                self.hover = at;
            }
            WM_LBUTTONDOWN => {
                unsafe {
                    let _ = SetFocus(Some(self.hwnd));
                    let _ = SetCapture(self.hwnd);
                }
                self.down = Some((at, x, y));
            }
            WM_LBUTTONDBLCLK => {
                if self.bin()
                    && let Control::Item(i) = at
                {
                    self.command("undelete", Some(i));
                }
            }
            WM_LBUTTONUP => {
                let down = self.down.take();
                unsafe {
                    let _ = ReleaseCapture();
                }
                if down.is_some_and(|(button, _, _)| button == at) && self.click(at, settings) {
                    return true;
                }
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => self.down = None,
            WM_RBUTTONUP => self.context(
                match at {
                    Control::Item(i) => Some(i),
                    _ => None,
                },
                settings,
            ),
            WM_MOUSEWHEEL if self.rename.is_none() => {
                self.step(if (w.0 >> 16) as i16 > 0 { -1 } else { 1 })
            }
            WM_KEYDOWN if self.key(VIRTUAL_KEY(w.0 as u16), settings) => return true,
            WM_CHAR => self.character(w.0 as u16, settings),
            _ => {}
        }
        if msg == WM_TIMER && !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
        false
    }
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
        let mut s = json!({"FolderViews":{},"InboxFolder":path});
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
}
