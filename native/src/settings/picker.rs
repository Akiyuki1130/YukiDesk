//! 设置内的选择页。保留父页的滚动位置、搜索结果和向导步骤。
use super::{Canvas, MODULES, NETEASE_MEDIA_HINT, Pref, Settings, Value, mix};
use crate::{audio, clock, metrics, os};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub struct OptionRow {
    pub value: String,
    label: String,
    detail: String,
    selected: bool,
    disabled: bool,
    danger: bool,
}

pub struct Picker {
    id: String,
    title: String,
    pub items: Vec<OptionRow>,
    focus: Option<usize>,
    scroll: f32,
    viewport: f32,
    restore_search: bool,
}

const ROW: f32 = 64.;

fn module(id: &str) -> Option<&str> {
    if id == "clockPosition" {
        Some("clock")
    } else {
        id.strip_prefix("layout:")?.split(':').next()
    }
}

fn device(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match id {
        "screen" => ("指定唤出屏幕", "RevealDisplayName", "主显示器"),
        "zone" => ("第二时区", "SecondTimeZoneId", "关闭"),
        "gpu" => ("监测显卡", "MonitorGpuLuid", "自动选择"),
        "source" => ("音乐来源", "PreferredMediaSource", "跟随系统"),
        _ => return None,
    })
}

fn neighbour(rows: &[Value], index: usize, forward: bool) -> Option<usize> {
    let zone = rows[index].num("Zone");
    let same_zone = |i: &usize| rows[*i].num("Zone") == zone;
    if forward {
        (index + 1..rows.len()).find(same_zone)
    } else {
        (0..index).rev().find(same_zone)
    }
}

impl Picker {
    pub fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            items: Vec::new(),
            focus: None,
            scroll: 0.,
            viewport: 0.,
            restore_search: false,
        }
    }

    pub fn add(
        &mut self,
        value: impl Into<String>,
        label: impl Into<String>,
        detail: impl Into<String>,
        selected: bool,
    ) {
        self.items.push(OptionRow {
            value: value.into(),
            label: label.into(),
            detail: detail.into(),
            selected,
            disabled: false,
            danger: false,
        });
    }
    pub fn disable(&mut self) {
        if let Some(last) = self.items.last_mut() {
            last.disabled = true
        }
    }
    pub fn danger(&mut self) {
        if let Some(last) = self.items.last_mut() {
            last.danger = true
        }
    }

    pub fn for_setting(id: &str, s: &Value, audio: &audio::Audio) -> Option<Self> {
        if let Some(key) = module(id) {
            let name = MODULES.iter().find(|m| m.0 == key)?.1;
            let rows = s.items("BarLayout");
            let index = rows.iter().position(|v| v.str("Id") == key)?;
            let row = &rows[index];
            let title = if key == "clock" {
                "时钟位置".into()
            } else {
                format!("{name}布局")
            };
            let mut p = Self::new(id, &title);
            for (i, label) in ["左侧", "中间", "右侧"].iter().enumerate() {
                p.add(i.to_string(), *label, "", row.num("Zone") == i as i32);
            }
            for (forward, code, label) in
                [(false, "earlier", "向前移动"), (true, "later", "向后移动")]
            {
                let other = neighbour(rows, index, forward)
                    .and_then(|i| MODULES.iter().find(|m| m.0 == rows[i].str("Id")));
                if let Some(m) = other {
                    p.add(code, label, format!("与「{}」交换位置", m.1), false);
                }
            }
            let keep = row.yes("KeepVisible");
            p.add(
                if keep { "release" } else { "keep" },
                if keep {
                    "取消优先显示"
                } else {
                    "优先显示"
                },
                if keep {
                    "空间不足时，允许将此模块收入「更多」"
                } else {
                    "顶栏空间不足时，优先保留这个模块"
                },
                false,
            );
            return Some(p);
        }
        if let Some((title, key, default)) = device(id) {
            let current = s.str(key);
            let mut p = Self::new(id, title);
            p.add("", default, "", current.is_empty());
            let options = match id {
                "screen" => os::monitors()
                    .into_iter()
                    .map(|(n, r)| {
                        let label = format!("{}    {} × {}", n, r.right - r.left, r.bottom - r.top);
                        (n, label)
                    })
                    .collect(),
                "zone" => clock::zones(),
                "gpu" => metrics::gpu_choices(),
                _ => audio.snapshot().sources,
            };
            for (value, label) in options {
                if !value.is_empty() {
                    let selected = value == current;
                    p.add(value, label, "", selected);
                }
            }
            if id == "source" && !s.yes("ShowMusic") && p.items.len() <= 1 {
                p.add(
                    "",
                    "请先开启「音乐」模块",
                    "在「概览」或「顶栏布局」中启用音乐胶囊后即可选择播放器",
                    false,
                );
                p.disable();
            }
            if !current.is_empty() && !p.items.iter().any(|v| v.selected) {
                p.add(current, current, "当前不可用", true);
                p.disable();
            }
            return Some(p);
        }
        if id == "uiFont" {
            let current = s.str("UiFontFamily");
            let mut p = Self::new(id, "界面字体");
            p.add("", "默认（Microsoft YaHei UI）", "系统标准中文无衬线字体", current.is_empty());
            for font in crate::draw::available_ui_fonts() {
                if !font.eq_ignore_ascii_case("Microsoft YaHei UI") {
                    let sel = font.eq_ignore_ascii_case(current);
                    p.add(font.clone(), font, "", sel);
                }
            }
            return Some(p);
        }
        if id == "themePreset" {
            let cur = s.num("ThemePreset");
            let mut p = Self::new(id, "主题配色预设");
            for (i, (name, desc)) in crate::draw::THEME_PRESETS.iter().enumerate() {
                p.add(i.to_string(), *name, *desc, cur == i as i32);
            }
            return Some(p);
        }
        if id == "accentSource" {
            let cur = s.num("AccentSource");
            let mut p = Self::new(id, "强调色来源");
            p.add("0", "跟随主题预设", "使用当前主题精心搭配的专属强调色", cur == 0);
            p.add("1", "跟随 Windows 系统强调色", "实时同步系统个性化主题色并自动校准可读性", cur == 1);
            p.add("2", "壁纸动态取色（Material You）", "从当前桌面壁纸聚类提取和谐主色", cur == 2);
            return Some(p);
        }
        if id == "barStyle" {
            let cur = s.num("BarStyle");
            let mut p = Self::new(id, "顶栏形态");
            p.add("0", "独立胶囊", "每个模块拥有独立悬浮药丸与玻璃折射", cur == 0);
            p.add("1", "分段多岛", "左、中、右三区各聚合成通透圆角大岛", cur == 1);
            p.add("2", "悬浮长岛", "整条顶栏合并为居中悬浮长岛", cur == 2);
            p.add("3", "贴边极简整条", "顶部全宽贴合条带与精致底边分隔线", cur == 3);
            return Some(p);
        }
        if id == "capsuleRadius" {
            let cur = s.num("CapsuleRadius");
            let mut p = Self::new(id, "胶囊圆角");
            p.add("0", "全圆药丸", "经典两端完全半圆胶囊风格", cur == 0);
            p.add("1", "柔和圆角 (12px)", "平衡圆润感与横向空间利用率", cur == 1);
            p.add("2", "现代方圆 (8px)", "贴近 Windows 11 Fluent 卡片语言", cur == 2);
            return Some(p);
        }
        if id == "barDensity" {
            let cur = s.num("BarDensity");
            let mut p = Self::new(id, "顶栏密度");
            p.add("0", "紧凑 (34px)", "更省屏幕纵向空间，适合笔记本", cur == 0);
            p.add("1", "标准 (38px)", "默认黄金视觉比例", cur == 1);
            p.add("2", "舒展 (42px)", "更从容的留白与触控点击区", cur == 2);
            return Some(p);
        }
        if id == "spectrumStyle" {
            let cur = s.num("SpectrumStyle");
            let mut p = Self::new(id, "音频频谱样式");
            p.add("0", "经典柱状", "底部对齐的经典 16 频段竖条", cur == 0);
            p.add("1", "镜像对称", "沿中心轴上下对称律动的现代声波", cur == 1);
            p.add("2", "丝滑波浪", "平滑贝塞尔曲线与柔和渐变面积填充", cur == 2);
            p.add("3", "极简点阵", "像素发光矩阵跃动风格", cur == 3);
            return Some(p);
        }
        if id == "barDisplay" {
            let cur = s.num("BarDisplayMode");
            let mut p = Self::new(id, "多屏顶栏模式");
            p.add("0", "仅主显示器", "仅在主屏幕顶部显示顶栏（最省资源）", cur == 0);
            p.add(
                "1",
                "全部显示器（混合 DPI 独立顶栏）",
                "每块副屏自动拥有独立顶栏与空间预留，共享后台采样零重复消耗",
                cur == 1,
            );
            return Some(p);
        }
        let (title, key, values) = match id {
            "theme" => (
                "设置主题",
                "SettingsThemeMode",
                [(0, "跟随系统"), (1, "浅色"), (2, "深色")],
            ),
            "material" => (
                "胶囊材质",
                "PillMaterial",
                [(0, "纯色"), (3, "高斯模糊"), (4, "液态玻璃")],
            ),
            "style" => (
                "液态玻璃样式",
                "GlassStyle",
                [(0, "清透"), (1, "柔雾"), (2, "自定义")],
            ),
            _ => return None,
        };
        let mut p = Self::new(id, title);
        let current = match (id, s.num(key)) {
            ("material", 0..=2) => 0,
            ("style", 2..) => 2,
            (_, n) => n,
        };
        for (value, label) in values {
            p.add(value.to_string(), label, "", current == value)
        }
        Some(p)
    }

    pub fn apply(id: &str, choice: &str, s: &mut Value) {
        if let Some(key) = module(id) {
            let Some(rows) = s["BarLayout"].as_array_mut() else {
                return;
            };
            let Some(i) = rows.iter().position(|v| v.str("Id") == key) else {
                return;
            };
            match choice {
                "0" | "1" | "2" => {
                    rows[i]["Zone"] = match choice {
                        "0" => 0,
                        "1" => 1,
                        _ => 2,
                    }
                    .into();
                    if key == "clock" {
                        s["TimeOnRight"] = (choice == "2").into()
                    }
                }
                "earlier" | "later" => {
                    if let Some(j) = neighbour(rows, i, choice == "later") {
                        rows.swap(i, j)
                    }
                }
                "keep" | "release" => rows[i]["KeepVisible"] = (choice == "keep").into(),
                _ => {}
            }
        } else if id == "uiFont" {
            s["UiFontFamily"] = choice.into();
        } else if let Some((_, key, _)) = device(id) {
            s[key] = choice.into()
        } else if let Ok(index) = choice.parse::<i32>() {
            match id {
                "theme" => s["SettingsThemeMode"] = index.into(),
                "themePreset" => s["ThemePreset"] = index.clamp(0, 5).into(),
                "accentSource" => s["AccentSource"] = index.clamp(0, 2).into(),
                "barStyle" => s["BarStyle"] = index.clamp(0, 3).into(),
                "capsuleRadius" => s["CapsuleRadius"] = index.clamp(0, 2).into(),
                "barDensity" => s["BarDensity"] = index.clamp(0, 2).into(),
                "barDisplay" => s["BarDisplayMode"] = index.clamp(0, 1).into(),
                "spectrumStyle" => s["SpectrumStyle"] = index.clamp(0, 3).into(),
                "material" => s["PillMaterial"] = index.into(),
                "style" => {
                    s["PillMaterial"] = 4.into();
                    s["GlassStyle"] = index.into();
                    if index < 2 {
                        s["GlassFrost"] = if index == 0 { 0.25 } else { 0.75 }.into()
                    }
                }
                _ => {}
            }
        }
    }

    fn cards(&self) -> usize {
        if module(&self.id).is_some() || matches!(self.id.as_str(), "theme" | "material" | "style")
        {
            3
        } else {
            0
        }
    }
    fn max_scroll(&self) -> f32 {
        ((self.items.len().saturating_sub(self.cards()) as f32) * ROW - self.viewport).max(0.)
    }
    pub(super) fn wheel(&mut self, delta: f32) {
        self.scroll = (self.scroll - delta * ROW).clamp(0., self.max_scroll());
        self.focus = None;
    }
    pub fn clear_focus(&mut self) {
        self.focus = None;
    }
    fn reveal(&mut self, idx: usize) {
        let y = idx.saturating_sub(self.cards()) as f32 * ROW;
        self.scroll = self
            .scroll
            .min(y)
            .max(y + ROW - self.viewport)
            .clamp(0., self.max_scroll());
    }
    pub fn key(&mut self, v: VIRTUAL_KEY) -> Option<String> {
        let len = self.items.len();
        let active = self
            .focus
            .or_else(|| self.items.iter().position(|item| item.selected));
        let down = matches!(v, VK_DOWN | VK_RIGHT | VK_NEXT | VK_HOME);
        let page = (self.viewport / ROW).floor().max(1.) as usize;
        let mut idx =
            match v {
                VK_BACK | VK_ESCAPE => return Some("pickerBack".into()),
                VK_RETURN | VK_SPACE => return active.map(|i| format!("pick:{i}")),
                VK_UP | VK_LEFT | VK_PRIOR => active
                    .unwrap_or(len)
                    .saturating_sub(if v == VK_PRIOR { page } else { 1 }),
                VK_DOWN | VK_RIGHT | VK_NEXT => {
                    active.map_or(0, |i| i + if v == VK_NEXT { page } else { 1 })
                }
                VK_HOME => 0,
                VK_END => len.saturating_sub(1),
                _ => return None,
            }
            .min(len.saturating_sub(1));
        while self.items.get(idx)?.disabled {
            idx = if down { idx + 1 } else { idx.checked_sub(1)? };
        }
        self.focus = Some(idx);
        self.reveal(idx);
        None
    }

    fn preview(&self, c: &Canvas, i: usize, x: f32, y: f32, w: f32) {
        if self.id == "theme" {
            for j in 0..2 {
                let dark = i == 2 || (i == 0 && j == 1);
                let (bg, rail, ink) = if dark {
                    (0x242328, 0x373338, 0xffbc97)
                } else {
                    (0xfffcf9, 0xf4e9e2, 0xaa4c29)
                };
                c.clip(x + w * 0.5 * j as f32, y, w * 0.5, 72.);
                c.fill(x, y, w, 72., 10., bg);
                c.fill(x, y, w * 0.28, 72., 10., rail);
                c.fill(x + w * 0.23, y, w * 0.05, 72., 0., rail);
                c.fill(x + 9., y + 14., w * 0.28 - 18., 6., 3., ink);
                for k in 0..3 {
                    let top = y + 12. + 19. * k as f32;
                    c.fill(x + w * 0.35, top, w * 0.57, 11., 4., rail);
                    c.fill(x + w * 0.82, top + 3., 10., 5., 2.5, ink);
                }
                c.unclip();
            }
            c.border(x + 0.5, y + 0.5, w - 1., 71., 10., c.line, 0.7, 1.);
            return;
        }
        let position = module(&self.id).is_some();
        c.fill(
            x,
            y,
            w,
            72.,
            10.,
            if position {
                mix(c.bg, c.accent, 0.11)
            } else {
                0xeeb490
            },
        );
        if position {
            c.fill(x + 8., y + 10., w - 16., 18., 9., mix(c.card, c.bg, 0.5));
            for j in 0..3 {
                let center = x + 30. + (w - 60.) * j as f32 / 2.;
                if j == i {
                    c.fill(center - 17., y + 13., 34., 12., 6., c.accent);
                    c.stroke(center, y + 31., center, y + 49., 1.4, c.accent);
                    c.fill(center - 3., y + 47., 6., 6., 3., c.accent);
                } else {
                    c.fill(center - 14., y + 16., 28., 6., 3., c.line);
                }
            }
        } else {
            c.fill(x + w * 0.64, y + 7., 37., 37., 18.5, 0xffebba);
            for k in 0..2 {
                c.fill(
                    x + 6. + k as f32 * w * 0.28,
                    y + 29. + 9. * k as f32,
                    w * 0.66,
                    37. - 9. * k as f32,
                    17.,
                    if k == 0 { 0xd77a58 } else { 0x995874 },
                );
            }
            let opacity = if self.id == "material" {
                [1., 0.72, 0.38][i]
            } else {
                [0.33, 0.74, 0.54][i]
            };
            c.tint(x + 20., y + 20., w - 40., 32., 16., 0xfff9f5, opacity);
            c.border(x + 20., y + 20., w - 40., 32., 16., 0xffffff, 0.8, 1.);
            if self.id == "style" && i == 2 {
                c.icon("\u{e9e9}", x, y, w, 72., 17., 0x6b3840);
            } else {
                c.center("10:24", x, y, w, 72., 14., 0x502e32, true);
            }
        }
    }

    fn appearance(&self, c: &Canvas, s: &Value, index: usize, x: f32, width: f32) {
        let theme = self.id == "theme";
        let dark = if theme {
            os::dark(index as i32)
        } else {
            c.dark
        };
        let y = 271.;
        let mid = x + width * 0.5;
        c.text("预览", x, 228., width, 36., 16., c.fg, true);
        Settings::scenery(c, [x, y, width, 235.], dark);
        if theme {
            let (bg, fg, accent) = if dark {
                (0x222126, 0xfff9f4, 0xffb995)
            } else {
                (0xfffcf9, 0x302928, 0xa74622)
            };
            let l = mid - 129.;
            c.tint(l, y + 63., 258., 120., 17., 0x241627, 0.11);
            c.fill(l, y + 57., 258., 120., 17., bg);
            c.snow(l + 31., y + 86., 11., accent);
            c.text("YukiDesk", l + 52., y + 67., 160., 38., 17., fg, true);
            c.stroke(l + 20., y + 111., l + 238., y + 111., 1., mix(bg, fg, 0.10));
            c.text("设置主题", l + 20., y + 122., 130., 36., 14., fg, false);
            c.text(
                &self.items[index].label,
                l + 166.,
                y + 122.,
                86.,
                36.,
                14.,
                accent,
                false,
            );
        } else {
            let opacity = if self.id == "material" {
                [1., 0.72, 0.4][index]
            } else {
                [0.34, 0.72, 0.3 + 0.55 * s.dec("GlassFrost")][index]
            };
            let base = if self.id == "material" && index == 0 {
                s.rgb("ThemeColor")
            } else {
                0x271c2a
            };
            for (dx, w) in [(-149., 42.), (-100., 102.), (9., 82.), (98., 51.)] {
                c.tint(mid + dx, y + 95., w, 42., 21., base, opacity);
                c.border(
                    mid + dx + 0.5,
                    y + 95.5,
                    w - 1.,
                    41.,
                    20.5,
                    0xffffff,
                    0.45,
                    1.,
                );
            }
            c.snow(mid - 128., y + 116., 10., 0xffffff);
            c.icon("\u{e838}", mid - 96., y + 95., 31., 42., 16., 0xffffff);
            c.text(
                "工作文件",
                mid - 64.,
                y + 95.,
                64.,
                42.,
                13.5,
                0xffffff,
                false,
            );
            c.center(
                "10:24:36",
                mid + 9.,
                y + 95.,
                82.,
                42.,
                13.5,
                0xffffff,
                false,
            );
            c.icon("\u{e995}", mid + 98., y + 95., 51., 42., 18., 0xffffff);
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Settings, c: &Canvas, s: &Value) {
        let x = 222.;
        let width = c.w - x - 30.;
        let back = ui.add(x, 18., 36., 36., "pickerBack");
        c.fill(x, 18., 36., 36., 12., if back { c.line } else { c.card });
        c.icon("\u{e72b}", x, 18., 36., 36., 16., c.fg);
        c.text(
            &self.title,
            x + 48.,
            16.,
            width - 240.,
            42.,
            22.,
            c.fg,
            true,
        );
        let cards = self.cards();
        let mut top = 77.;
        let bottom = c.h - if ui.guide.is_some() { 78. } else { 25. };
        if self.id == "source" {
            c.fill(x, top, width, 68., 12., mix(c.card, c.accent, 0.09));
            c.icon("\u{e946}", x + 12., top + 10., 27., 22., 15., c.accent);
            c.text(
                "找不到网易云音乐？",
                x + 48.,
                top + 8.,
                width - 65.,
                25.,
                14.,
                c.fg,
                true,
            );
            c.text(
                &format!("{NETEASE_MEDIA_HINT}。开启后播放一首歌，再打开此页。"),
                x + 48.,
                top + 33.,
                width - 65.,
                23.,
                13.,
                c.sub,
                false,
            );
            top += 82.;
        }
        if cards > 0 {
            let w = (width - 24.) / 3.;
            let mut example = self
                .items
                .iter()
                .take(cards)
                .position(|item| item.selected)
                .unwrap_or(0);
            for i in 0..cards {
                let item = &self.items[i];
                let l = x + i as f32 * (w + 12.);
                let over = ui.add(l, top, w, 138., &format!("pick:{i}"));
                let focus = self.focus == Some(i);
                if over || focus {
                    example = i
                }
                let on = item.selected;
                c.fill(
                    l,
                    top,
                    w,
                    138.,
                    14.,
                    mix(
                        c.card,
                        c.accent,
                        if on {
                            0.12
                        } else if over {
                            0.06
                        } else {
                            0.
                        },
                    ),
                );
                if on || focus || over {
                    c.border(
                        l + 1.,
                        top + 1.,
                        w - 2.,
                        136.,
                        13.,
                        c.accent,
                        if on || focus { 1. } else { 0.48 },
                        if on { 1.7 } else { 1. },
                    );
                }
                self.preview(c, i, l + 13., top + 13., w - 26.);
                c.text(
                    &item.label,
                    l + 17.,
                    top + 93.,
                    w - 58.,
                    35.,
                    14.,
                    if on { c.accent } else { c.fg },
                    on,
                );
                c.border(
                    l + w - 34.,
                    top + 102.,
                    16.,
                    16.,
                    8.,
                    if on { c.accent } else { c.sub },
                    1.,
                    1.35,
                );
                if on {
                    c.fill(l + w - 30., top + 106., 8., 8., 4., c.accent)
                }
            }
            if self.items.len() == cards {
                self.appearance(c, s, example, x, width);
                return;
            }
            if let Some(key) = module(&self.id) {
                ui.bar_preview(c, [x, 231., width, 137.], s, Some((key, example)));
            }
            c.text("排列与显示", x, 375., width, 36., 16., c.fg, true);
            top = 417.;
        }
        let first = self.viewport == 0.;
        self.viewport = bottom - top;
        if first && let Some(current) = self.items.iter().position(|v| v.selected) {
            self.reveal(current);
        }
        let max = self.max_scroll();
        if max > 0. {
            let thumb = (self.viewport * self.viewport / (self.viewport + max)).max(24.);
            c.fill(
                c.w - 16.,
                top + (self.viewport - thumb) * self.scroll / max,
                4.,
                thumb,
                2.,
                mix(c.line, c.sub, 0.45),
            );
        }
        c.clip(x - 1., top, width + 2., self.viewport);
        let start = cards + (self.scroll / ROW).floor() as usize;
        for (i, item) in self.items.iter().enumerate().skip(start) {
            let y = top + (i - cards) as f32 * ROW - self.scroll;
            if y >= bottom {
                break;
            }
            let over = !item.disabled
                && ui.add(
                    x,
                    y.max(top),
                    width,
                    ((y + 59.).min(bottom) - y.max(top)).max(0.),
                    &format!("pick:{i}"),
                );
            let accent = if item.danger {
                if c.dark { 0xff998b } else { 0xb13c34 }
            } else {
                c.accent
            };
            let on = item.selected;
            c.fill(
                x,
                y,
                width,
                59.,
                12.,
                mix(
                    c.card,
                    accent,
                    if on {
                        0.12
                    } else if over {
                        0.07
                    } else {
                        0.
                    },
                ),
            );
            if self.focus == Some(i) {
                c.border(x + 0.5, y + 0.5, width - 1., 58., 12., accent, 1., 1.);
            }
            let text = if item.disabled {
                mix(c.card, c.sub, 0.72)
            } else if on || item.danger {
                accent
            } else {
                c.fg
            };
            let single = item.detail.is_empty();
            c.text(
                &item.label,
                x + 18.,
                y + if single { 0. } else { 6. },
                width - 78.,
                if single { 59. } else { 25. },
                14.,
                text,
                on,
            );
            if !single {
                c.text(
                    &item.detail,
                    x + 18.,
                    y + 30.,
                    width - 78.,
                    21.,
                    12.,
                    if item.disabled { text } else { c.sub },
                    false,
                );
            }
            if on {
                c.icon("\u{e73e}", x + width - 50., y, 40., 59., 17., accent);
            } else if !item.disabled {
                let symbol = match item.value.as_str() {
                    "up" | "earlier" => "\u{e74a}",
                    "down" | "later" => "\u{e74b}",
                    "keep" | "pin" => "\u{e718}",
                    "release" | "unpin" => "\u{e77a}",
                    "delete" | "remove" | "unlink" => "\u{e74d}",
                    "rename" => "\u{e70f}",
                    "open" => "\u{e8a7}",
                    _ => "\u{e76c}",
                };
                c.icon(
                    symbol,
                    x + width - 50.,
                    y,
                    40.,
                    59.,
                    14.,
                    if item.danger || over { accent } else { c.sub },
                );
            }
        }
        c.unclip();
    }
}

impl Settings {
    pub fn open_picker(&mut self, mut page: Picker, millis: i32) {
        page.restore_search = self.search;
        self.search = false;
        self.hover.clear();
        self.picker = Some(page);
        self.slide(true, millis);
    }

    pub fn close_picker(&mut self, millis: i32) {
        if let Some(p) = self.picker.take() {
            self.search = p.restore_search;
            if self.search {
                self.focus_changed(true);
            }
            self.hover.clear();
            self.slide(false, millis);
        }
    }

    pub fn pick(&mut self, index: usize, millis: i32) -> Option<(String, String)> {
        let page = self.picker.as_ref()?;
        let item = page.items.get(index)?;
        if item.disabled {
            return None;
        }
        let picked = (page.id.clone(), item.value.clone());
        self.close_picker(millis);
        Some(picked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn preferences() -> Value {
        let mut s = json!({"ShowClock": false});
        crate::config::normalize(&mut s, std::path::Path::new(r"C:\yuki-test"));
        s
    }

    #[test]
    fn hidden_clock_keeps_its_position_in_both_settings_pages() {
        let mut s = preferences();
        let mut ui = Settings::default();
        let c = Canvas::new(1350, 963, 1.5).unwrap();
        for page in [5, 6] {
            ui.go(page);
            ui.render(&c, &s, &[]).unwrap();
            let row = |name: &str| ui.hits.iter().find(|h| h.id == name).unwrap().r[1];
            let (show, position) = (row("?ShowClock"), row("clockPosition"));
            assert_eq!(position - show, 60.);
            assert_eq!(ui.hit(833., show + 28.), "?ShowClock");
            assert_eq!(ui.hit(833., position + 28.), "clockPosition");
            let p = Picker::for_setting("clockPosition", &s, &audio::Audio::start()).unwrap();
            ui.open_picker(p, 0);
            ui.render(&c, &s, &[]).unwrap();
            assert_eq!(ui.hit(228., 25.), "pickerBack");
            assert_eq!(ui.hit(735., 158.), "pick:2");
            let (id, choice) = ui.pick(2, 0).unwrap();
            Picker::apply(&id, &choice, &mut s);
            assert!(!s.yes("ShowClock"));
            assert!(s.yes("TimeOnRight"));
            assert_eq!(super::super::value(&s, "clockPosition"), "右侧");
            assert_eq!(ui.page, page);
        }
        s["ShowClock"] = true.into();
        Picker::apply("clockPosition", "1", &mut s);
        assert!(s.yes("ShowClock"));
        assert!(!s.yes("TimeOnRight"));
        assert_eq!(super::super::value(&s, "clockPosition"), "中间");
    }

    #[test]
    fn picker_scroll_and_keyboard_do_not_move_the_parent_or_choose_disabled_items() {
        let mut ui = Settings::default();
        ui.go(6);
        ui.focus_search();
        ui.query = "时钟".into();
        ui.scroll = 60.;
        let mut p = Picker::new("zone", "第二时区");
        for i in 0..100 {
            p.add(i.to_string(), format!("第 {i} 项"), "", i == 61);
        }
        p.disable();
        ui.open_picker(p, 0);
        let c = Canvas::new(900, 642, 1.).unwrap();
        let s = preferences();
        ui.render(&c, &s, &[]).unwrap();
        assert_eq!(ui.hit(320., 580.), "pick:61");
        ui.wheel(-100.);
        ui.render(&c, &s, &[]).unwrap();
        assert_eq!(ui.hit(320., 580.), "");
        assert!(ui.pick(99, 0).is_none());
        let p = ui.picker.as_mut().unwrap();
        p.key(VK_END);
        assert_eq!(p.key(VK_RETURN).as_deref(), Some("pick:98"));
        assert_eq!(p.key(VK_ESCAPE).as_deref(), Some("pickerBack"));
        ui.close_picker(0);
        assert!(ui.search);
        assert_eq!(ui.query, "时钟");
        assert_eq!(ui.scroll, 60.);
    }

    #[test]
    fn selection_retains_material_values_and_style_defaults() {
        let mut s = preferences();
        for (id, i, key, value) in [
            ("theme", 2, "SettingsThemeMode", 2),
            ("material", 1, "PillMaterial", 3),
            ("style", 1, "GlassStyle", 1),
        ] {
            let p = Picker::for_setting(id, &s, &audio::Audio::start()).unwrap();
            Picker::apply(id, &p.items[i].value, &mut s);
            assert_eq!(s.num(key), value);
        }
        assert_eq!(s.num("PillMaterial"), 4);
        assert_eq!(s.dec("GlassFrost"), 0.75);
    }
}
