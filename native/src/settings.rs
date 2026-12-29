//! 设置页使用与顶栏相同的 DirectWrite 画布。每次绘制同时记录命中区域，搜索复用原始控件。
use crate::{
    bar::Pill,
    config::{MODULES, Pref},
    draw::{Canvas, mix},
    files, manage, os,
};
use serde_json::Value;
mod input;
mod motion;
mod picker;
use input::TextInput;
use motion::{Switches, Transition};
pub use picker::Picker;
pub const PAGES: [(&str, &str); 9] = [
    ("概览", "\u{e80f}"),
    ("通用", "\u{e713}"),
    ("外观", "\u{e790}"),
    ("小文件夹", "\u{e838}"),
    ("常用项", "\u{e734}"),
    ("顶栏布局", "\u{e8a9}"),
    ("时间与监测", "\u{e823}"),
    ("预设与备份", "\u{e81c}"),
    ("关于", "\u{e946}"),
];
pub const MODS: [&str; 12] = [
    "ShowPower",
    "ShowThisPc",
    "ShowRecycleBin",
    "ShowFolders",
    "ShowFavorites",
    "ShowMonitorCpu",
    "ShowMonitorGpu",
    "ShowMonitorMemory",
    "ShowMonitorNetwork",
    "ShowSpectrum",
    "ShowMusic",
    "ShowVolume",
];
pub const PRESETS: [(&str, &str, &str); 4] = [
    ("精简", "只留必要入口", "001100000001"),
    ("日常", "工作与文件", "111110000011"),
    ("影音", "音乐与频谱", "001110000111"),
    ("监测", "实时看负载", "111101111111"),
];
const NETEASE_MEDIA_HINT: &str = "网易云音乐 → 设置 → 系统 → 开启 SMTC";

const GUIDE: [(&str, &str, usize); 6] = [
    (
        "启动与唤出",
        "点击顶栏雪花打开设置。用快捷键或鼠标触顶，可在其他窗口上方显示顶栏。",
        1,
    ),
    ("外观与缩放", "设置顶栏材质、界面缩放和设置页主题。", 2),
    (
        "小文件夹",
        "悬停查看图标，用滚轮上下浏览。双击小文件夹可在资源管理器中打开。",
        3,
    ),
    (
        "顶栏布局",
        "点击模块名称调整位置，右侧开关控制显示。右键「此电脑」可选择「属性」。",
        5,
    ),
    (
        "时钟与计时",
        "悬停时钟可查看月历、农历、节假日与第二时区，或使用快捷倒计时与环境音。",
        6,
    ),
    (
        "监测与媒体",
        "选择顶栏监测项目和音乐来源。支持的 AMD 处理器可通过 PawnIO 读取温度。",
        6,
    ),
];
/// 行内调色板 12 款精选预设色
pub const SWATCHES: [&str; 12] = [
    "#1D1E28", "#141B24", "#0C0C0F", "#161D19", "#1A1724", "#261725", "#FFB995", "#7DD3FC",
    "#86EFAC", "#C4B5FD", "#F59E0B", "#FFFFFF",
];

/// 判断设置键是否支持行内精细滑块，并返回 `(min, max, int_only)`。
pub fn slider_spec(k: &str) -> Option<(f64, f64, bool)> {
    Some(match k {
        "Scale" => (0.75, 1.5, false),
        "GlassFrost" | "ThemeOpacity" | "BorderOpacity" | "BarBgOpacity" | "GlassOpacity"
        | "GlassTintOpacity" | "GlassGapFill" | "GlassRim" | "GlassRefraction" | "GlassChroma" => {
            let min = if matches!(k, "ThemeOpacity" | "GlassOpacity") {
                0.05
            } else {
                0.
            };
            (min, 1., false)
        }
        "BorderThickness" => (0., 4., false),
        "GlassBlurRadius" => (0., 60., false),
        "AnimationDurationMs" | "WallpaperFadeDurationMs" => (0., 1200., true),
        "HoverCloseDelayMs" => (80., 2000., true),
        "DesktopSpaceHeight" => (32., 200., true),
        "RevealEdgeDwellMs" => (0., 1500., true),
        "RevealDurationSeconds" => (1., 30., true),
        "GlassMaxFps" => (0., 300., true),
        "AmbientVolume" => (0., 100., true),
        "CpuAlertTemp" => (50., 105., true),
        _ => return None,
    })
}

struct Hit {
    r: [f32; 4],
    id: String,
}
pub struct Editor {
    pub id: String,
    pub title: String,
    pub value: String,
}
struct PreviewCache {
    wp_epoch: u64,
    bw: u32,
    bh: u32,
    blur: usize,
    wp_id: u64,
    wp_bytes: Vec<u8>,
    frame: Option<crate::glass::Frame>,
}

#[derive(Default)]
pub struct Settings {
    pub page: usize,
    pub guide: Option<usize>,
    pub query: String,
    pub search: bool,
    pub index: usize,
    pub scroll: f32,
    max: f32,
    pub hover: String,
    hits: Vec<Hit>,
    results: Vec<String>,
    pub editor: Option<Editor>,
    pub picker: Option<Picker>,
    pub anim: Option<Transition>,
    switches: Switches,
    input: TextInput,
    pub undo: Vec<Value>,
    pub redo: Vec<Value>,
    pub status: String,
    pub keys: bool,
    pub note: String,
    pub advanced_glass: bool,
    pub preview_real_wp: bool,
    pub slider_drag: Option<(String, f32, f32, Value, f64, f32, bool)>,
    pub last_slider_click: Option<(String, std::time::Instant)>,
    pub scroll_drag: Option<(f32, f32, f32, f32)>,
    pub scroll_travel: f32,
    pub resize_drag: Option<(windows::Win32::Foundation::POINT, f32, f32)>,
    pub color_drag: Option<u8>,
    pub hsv_hue: f32,
    toast: Option<(String, std::time::Instant)>,
    preview_cache: Option<PreviewCache>,
}
type Row = (String, String, String);
fn label(key: &str) -> &str {
    MODULES.iter().find(|v| v.2 == key).map_or("", |v| v.1)
}
fn rows(
    page: usize,
    s: &Value,
    folders: &[String],
    status: &str,
    note: &str,
    show_advanced_glass: bool,
) -> Vec<Row> {
    let mut r = vec![];
    macro_rules! row {
        ($a:expr,$b:expr,$c:expr) => {
            r.push(($a.to_string(), $b.to_string(), $c.to_string()))
        };
    }
    match page {
        1 => {
            row!("开机自启", "登录 Windows 时自动启动 YukiDesk", "?AutoStart");
            row!(
                "鼠标触顶唤出",
                "在屏幕顶边停留，让顶栏暂时显示在窗口上方",
                "?RevealOnTopEdge"
            );
            row!(
                "触顶停留",
                "鼠标停留多久后唤出，单位为毫秒",
                "#RevealEdgeDwellMs"
            );
            row!("排除应用", "这些应用在前台时禁用触顶唤出", "exclude");
            row!(
                "全局快捷键",
                "默认 Ctrl + Alt + Y，游戏内也能临时呼出",
                "?RevealWithHotkey"
            );
            row!("更改组合键", "点击后按下新的组合键", "hotkey");
            row!(
                "快捷键显示时长",
                "唤出后的停留秒数",
                "#RevealDurationSeconds"
            );
            row!(
                "跟随鼠标所在屏幕",
                "在当前鼠标所在的显示器上唤出",
                "?RevealOnPointerScreen"
            );
            row!(
                "指定唤出屏幕",
                if s.str("RevealDisplayName").is_empty() {
                    "主显示器"
                } else {
                    s.str("RevealDisplayName")
                },
                "screen"
            );
            row!(
                "预留桌面空间",
                "最大化窗口时为顶栏留出高度",
                "?ReserveDesktopSpace"
            );
            row!(
                "预留高度",
                "桌面空间高度，单位为逻辑像素",
                "#DesktopSpaceHeight"
            );
            row!(
                "遮挡时节能",
                "窗口完全挡住顶栏时暂停玻璃、动画和性能采样",
                "?EcoWhenCovered"
            );
            row!(
                "面板收起延迟",
                "移出面板后的等待毫秒数",
                "#HoverCloseDelayMs"
            );
            row!(
                "动画时长",
                "设置窗口、页面和面板的过渡时长，单位为毫秒。0 关闭动画",
                "#AnimationDurationMs"
            );
            row!(
                "逐窗口取景",
                "玻璃可随屏幕截图和录制一起显示",
                "?ShowInScreenCapture"
            );
            row!("只采样壁纸", "减少取景开销，忽略其他窗口", "?WallpaperOnlyCapture");
            row!("冻结面板玻璃", "展开后复用首帧", "?FreezePanelGlass");
            row!("多屏顶栏模式", "仅在主屏显示，或在所有显示器独立显示顶栏", "barDisplay");
            row!(
                "配置云同步目录",
                if s.str("SyncDirectory").is_empty() {
                    "未设置（可选 OneDrive / 坚果云目录自动镜像同步）"
                } else {
                    s.str("SyncDirectory")
                },
                "syncDir"
            );
            row!(
                "全局命令面板 (Spotlight)",
                "按 Alt + Space 极速检索文件、应用、命令与计算器",
                "?SpotlightEnabled"
            );
            row!(
                "全局麦克风闭麦热键",
                "按 Ctrl + Shift + M 一键静音或取消静音麦克风",
                "?MicMuteHotkeyEnabled"
            );
            row!(
                "硬件加速渲染 (DComp)",
                "自动启用 DirectComposition / GPU 液态玻璃，更改后重启生效",
                "?GpuAccel"
            );
        }
        2 => {
            row!("设置主题", "跟随 Windows，或固定浅色、深色", "theme");
            row!("主题配色预设", "6 套精选深浅配色方案", "themePreset");
            row!("强调色来源", "主题默认、跟随系统或壁纸动态取色", "accentSource");
            row!("顶栏形态", "独立胶囊、分段多岛、悬浮长岛或贴边整条", "barStyle");
            row!("胶囊圆角", "全圆药丸、柔和圆角或现代方圆", "capsuleRadius");
            row!("顶栏密度", "紧凑、标准或舒展高度", "barDensity");
            row!("界面字体", "自定义顶栏与设置界面显示字体", "uiFont");
            row!("胶囊材质", "纯色、高斯模糊和液态玻璃", "material");
            row!("界面缩放", "拖动滑块或点击数值调整界面缩放", "#Scale");
            row!(
                "跟随背景",
                "根据背景亮度调整文字和图标",
                "?FollowCapsuleBackground"
            );
            row!("液态玻璃样式", "清透、柔雾或自定义", "style");
            row!("雾面强度", "从 0 到 1，越大越柔和", "#GlassFrost");
            row!("文字颜色", "关闭跟随背景后生效", "$ThemeTextColor");
            row!("胶囊底色", "纯色胶囊与玻璃降级时使用", "$ThemeColor");
            row!("胶囊不透明度", "范围 0.05 到 1", "#ThemeOpacity");
            row!("显示边框", "为胶囊添加一圈高光", "?BorderEnabled");
            row!("边框颜色", "选择边缘高光颜色", "$BorderColor");
            row!("边框宽度", "范围 0 到 4", "#BorderThickness");
            row!("边框不透明度", "范围 0 到 1", "#BorderOpacity");
            row!("背景条颜色", "胶囊之间的背景", "$BarBgColor");
            row!(
                "背景条不透明度",
                "设为 0 时空白处可点击穿透",
                "#BarBgOpacity"
            );
            row!(
                if show_advanced_glass {
                    "收起高阶光学微调"
                } else {
                    "展开高阶光学微调"
                },
                "模糊半径、折射、色散、边缘光、帧率与壁纸过渡",
                "toggleAdvancedGlass"
            );
            if show_advanced_glass {
                for (k, t) in [
                    ("GlassBlurRadius", "高斯模糊半径"),
                    ("GlassOpacity", "玻璃不透明度"),
                    ("GlassTintOpacity", "玻璃染色强度"),
                    ("GlassGapFill", "间隙玻璃"),
                    ("GlassRim", "边缘光强度"),
                    ("GlassRefraction", "折射强度"),
                    ("GlassChroma", "色散强度"),
                    ("GlassMaxFps", "刷新帧率上限"),
                    ("WallpaperFadeDurationMs", "壁纸换图过渡"),
                ] {
                    row!(
                        t,
                        match k {
                            "GlassMaxFps" => "0 自动，手动上限 300 帧",
                            "WallpaperFadeDurationMs" => "0 至 1200 毫秒",
                            "GlassBlurRadius" => "0 至 60 像素",
                            _ => "范围 0 到 1",
                        },
                        format!("#{k}")
                    )
                }
                row!("玻璃染色", "选择或输入六位十六进制颜色", "$GlassTint");
            }
        }
        3 => {
            row!(
                "默认拖入操作",
                "按住 Ctrl 复制，按住 Shift 移动。仅支持复制的来源仍会复制。",
                "drop"
            );
            row!(
                "展开方式",
                "竖向每排最多 4 个图标，滚轮上下浏览。分页每排 5 个。",
                "folderView"
            );
            row!(
                "显示小文件夹",
                "悬停预览，双击在资源管理器中打开",
                "?ShowFolders"
            );
        }
        4 => {
            row!(
                "显示常用项",
                "把常用文件、网址和目录放在一个入口",
                "?ShowFavorites"
            );
            row!(
                "记录最近打开",
                "只在本机保留最近打开的 20 项",
                "?TrackRecentDesktopTargets"
            );
        }
        5 => {
            row!(
                "合并性能指标",
                "将已开启的监测项合为一个胶囊",
                "?CombinePerfModules"
            );
            for v in s.items("BarLayout") {
                if let Some((id, title, key, _)) = MODULES.iter().find(|v2| v2.0 == v.str("Id")) {
                    if *id == "clock" {
                        clock_rows(&mut r);
                        continue;
                    }
                    let group = ["左侧", "中间", "右侧"][v.num("Zone").clamp(0, 2) as usize];
                    row!(
                        title,
                        format!(
                            "{}{}   ·   点击更改位置、排序或固定",
                            group,
                            if v.yes("KeepVisible") {
                                "   ·   优先显示"
                            } else {
                                ""
                            }
                        ),
                        format!("layout:{id}:{key}")
                    );
                }
            }
        }
        6 => {
            clock_rows(&mut r);
            row!("显示秒数", "在时钟上显示秒", "?ShowSeconds");
            row!("日期", "在时钟上显示月日", "?ShowDate");
            row!("星期", "在时钟上显示星期", "?ShowWeekday");
            row!(
                "环境音默认音量",
                "时钟面板雨声、暖炉、溪流与棕噪的默认音量（0–100%）",
                "#AmbientVolume"
            );
            row!(
                "第二时区",
                if s.str("SecondTimeZoneId").is_empty() {
                    "关闭"
                } else {
                    s.str("SecondTimeZoneId")
                },
                "zone"
            );
            row!("监测显卡", "多显卡设备可选择要显示的 GPU", "gpu");
            row!(
                "原生 CPU 温度",
                if status.is_empty() {
                    "检查 PawnIO、下载或从本地安装"
                } else {
                    status
                },
                "pawn"
            );
            row!("音乐来源", NETEASE_MEDIA_HINT, "source");
            row!(
                "音频频谱",
                "仅在顶栏显示。停止播放后自动归零休眠",
                "?ShowSpectrum"
            );
            row!(
                "频谱待机动画",
                "连续静音 30 秒后播放待机涟漪（关闭可降低空闲能耗）",
                "?SpectrumIdleAnimation"
            );
            row!(
                "音频频谱样式",
                "经典柱状、镜像对称、丝滑波浪或极简点阵",
                "spectrumStyle"
            );
            row!(
                "法定节假日休/班徽章",
                "在月历格右上角显示休/班角标与距下一假期倒计时",
                "?ShowClockHolidays"
            );
            row!(
                "原生剪贴板历史",
                "轻量记录最近 50 条剪贴板（Alt+V 呼出），自动跳过密码管理器",
                "?ClipboardHistoryEnabled"
            );
            row!(
                "CPU 高温预警阈值",
                "处理器温度达到设定摄氏度时弹出系统高温警告 Toast",
                "#CpuAlertTemp"
            );
        }
        8 => {
            row!(
                concat!("YukiDesk ", env!("CARGO_PKG_VERSION")),
                "Windows 桌面顶栏   ·   Rust   /   DirectWrite",
                "repo"
            );
            row!(
                "图形渲染后端",
                crate::render_gpu::backend_status(),
                "gpuInfo"
            );
            row!(
                "检查更新",
                if note.is_empty() {
                    "从 GitHub 获取适用的正式版"
                } else {
                    note
                },
                "update"
            );
            row!(
                "自动检查更新",
                "启动后检查 GitHub Releases",
                "?AutoCheckUpdate"
            );
            row!(
                "自动下载",
                "校验安装包，下载完成后可选择安装",
                "?AutoUpdate"
            );
            row!(
                "加入 Beta 预览通道",
                "允许检测并尝鲜 GitHub 预发布版本（Prerelease）",
                "?BetaChannel"
            );
            row!(
                "导出脱敏诊断报告",
                "收集硬件后端、多屏 DPI 与脱敏配置以便反馈排查",
                "exportDiag"
            );
            row!("打开数据目录", "查看配置和备份", "data");
            row!("设置向导", "重新了解常用功能", "guide");
            row!("秋雪的小窝", "akiyuki.cn", "site");
            row!("第三方组件", "Unicode、PawnIO 和开源依赖说明", "license");
        }
        _ => {}
    }
    if matches!(page, 3 | 4 | 7) {
        r.extend(manage::rows(page, s, folders));
        if page == 3 {
            r.push((
                "单击选中 / 双击打开".into(),
                "开启后小文件夹单击仅选中文件，双击才启动打开".into(),
                "?SingleClickSelect".into(),
            ));
        }
    }
    r
}
fn clock_rows(rows: &mut Vec<Row>) {
    rows.push((
        "显示时钟".into(),
        "在顶栏显示时间".into(),
        "?ShowClock".into(),
    ));
    rows.push((
        "时钟位置".into(),
        "选择顶栏左侧、中间或右侧，调整顺序和显示优先级".into(),
        "clockPosition".into(),
    ));
}
fn value(s: &Value, id: &str) -> String {
    if let Some(k) = id.strip_prefix('#') {
        let n = s.dec(k);
        return format!("{n:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned();
    }
    if let Some(k) = id.strip_prefix('$') {
        return s.str(k).into();
    }
    match id {
        "clockPosition" => {
            let zone = s
                .items("BarLayout")
                .iter()
                .find(|v| v.str("Id") == "clock")
                .map_or(1, |v| v.num("Zone"));
            ["左侧", "中间", "右侧"][zone.clamp(0, 2) as usize]
        }
        "drop" => {
            if s.yes("CopyOnFolderDrop") {
                "复制"
            } else {
                "移动"
            }
        }
        "theme" => ["跟随系统", "浅色", "深色"]
            .get(s.num("SettingsThemeMode") as usize)
            .copied()
            .unwrap_or("跟随系统"),
        "themePreset" => crate::draw::THEME_PRESETS
            .get(s.num("ThemePreset") as usize)
            .map_or("暖雪陶土", |v| v.0),
        "accentSource" => ["跟随主题", "系统强调色", "壁纸取色"]
            .get(s.num("AccentSource") as usize)
            .copied()
            .unwrap_or("跟随主题"),
        "barStyle" => ["独立胶囊", "分段多岛", "悬浮长岛", "贴边整条"]
            .get(s.num("BarStyle") as usize)
            .copied()
            .unwrap_or("独立胶囊"),
        "capsuleRadius" => ["全圆药丸", "柔和 12px", "现代 8px"]
            .get(s.num("CapsuleRadius") as usize)
            .copied()
            .unwrap_or("全圆药丸"),
        "barDensity" => ["紧凑", "标准", "舒展"]
            .get(s.num("BarDensity") as usize)
            .copied()
            .unwrap_or("标准"),
        "barDisplay" => if s.num("BarDisplayMode") == 1 {
            "全部显示器"
        } else {
            "仅主显示器"
        },
        "spectrumStyle" => ["经典柱状", "镜像对称", "丝滑波浪", "极简点阵"]
            .get(s.num("SpectrumStyle") as usize)
            .copied()
            .unwrap_or("经典柱状"),
        "uiFont" => {
            let f = s.str("UiFontFamily");
            if f.is_empty() { "默认字体" } else { f }
        }
        "material" => match s.num("PillMaterial") {
            3 => "高斯模糊",
            4 => "液态玻璃",
            _ => "纯色",
        },
        "style" => match s.num("GlassStyle") {
            0 => "清透",
            1 => "柔雾",
            _ => "自定义",
        },
        "hotkey" => {
            let m = s.num("RevealHotkeyModifiers");
            let k = os::vk(s.num("RevealHotkeyKey"));
            return format!(
                "{}{}{}{}{}",
                if m & 2 != 0 { "Ctrl + " } else { "" },
                if m & 1 != 0 { "Alt + " } else { "" },
                if m & 4 != 0 { "Shift + " } else { "" },
                if m & 8 != 0 { "Win + " } else { "" },
                if k >= 112 {
                    format!("F{}", k - 111)
                } else {
                    char::from_u32(k).unwrap_or('Y').to_string()
                }
            );
        }
        _ => "",
    }
    .into()
}
impl Settings {
    pub fn notify(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), std::time::Instant::now()));
    }
    /// Toast 处于淡入/淡出动画或刚超时待最后一次清屏时返回 true。
    pub fn toast_needs_redraw(&self) -> bool {
        self.toast.as_ref().is_some_and(|(_, t)| {
            let e = t.elapsed().as_secs_f32();
            e < 0.18 || e >= 2.15
        })
    }
    /// 处于稳态展示期（0.18..2.15s）时返回距淡出开始的毫秒数，用于精准单次定时唤醒。
    pub fn toast_next_delay(&self) -> Option<u32> {
        let (_, t) = self.toast.as_ref()?;
        let e = t.elapsed().as_secs_f32();
        if (0.18..2.15).contains(&e) {
            Some(((2.15 - e) * 1000.).ceil().max(16.) as u32)
        } else {
            None
        }
    }
    pub fn clear_preview_cache(&mut self) {
        self.preview_cache = None;
    }
    pub fn hit_rect(&self, target: &str) -> Option<[f32; 4]> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.id == target)
            .map(|h| h.r)
    }
    pub fn max_scroll(&self) -> f32 {
        self.max
    }
    pub fn go(&mut self, p: usize) {
        self.picker = None;
        self.page = p;
        self.switches = Switches::default();
        self.input.reset();
        self.scroll = 0.;
        self.index = 0;
        self.query.clear();
        self.search = false;
        self.editor = None;
        self.hover.clear();
        self.keys = false;
    }
    pub fn edit(&mut self, id: &str, title: &str, v: &str) {
        self.input.focus(v.len(), true);
        if id.starts_with('$') {
            let trimmed = v.trim().trim_start_matches('#');
            if trimmed.len() == 6
                && let Ok(rgb) = u32::from_str_radix(trimmed, 16)
            {
                let (h, s, val) = crate::draw::rgb_to_hsv(rgb);
                self.hsv_hue = if s > 0.05 && val > 0.05 { h } else { 20. };
            } else {
                self.hsv_hue = 20.;
            }
        }
        self.editor = Some(Editor {
            id: id.into(),
            title: title.into(),
            value: v.into(),
        });
    }
    pub fn focus_editor_end(&mut self) {
        if let Some(e) = &self.editor {
            self.input.focus(e.value.len(), false);
        }
    }
    pub fn focus_search_end(&mut self) {
        self.input.reset();
        self.input.focus(self.query.len(), false);
    }
    pub fn hit(&self, x: f32, y: f32) -> String {
        let x = self.anim.as_ref().map_or(x, |a| a.source_x(x, y));
        self.hits
            .iter()
            .rev()
            .find(|hit| {
                let [l, t, w, h] = hit.r;
                x >= l && x < l + w && y >= t && y < t + h
            })
            .map(|hit| hit.id.clone())
            .unwrap_or_default()
    }
    fn add(&mut self, x: f32, y: f32, w: f32, h: f32, id: &str) -> bool {
        self.hits.push(Hit {
            r: [x, y, w, h],
            id: id.into(),
        });
        self.hover == id
    }
    pub fn wheel(&mut self, d: f32) {
        if let Some(picker) = &mut self.picker {
            picker.wheel(d);
        } else {
            self.scroll = (self.scroll - d * 60.).clamp(0., self.max)
        }
    }
    pub fn selected(&self) -> String {
        self.results.get(self.index).cloned().unwrap_or_default()
    }
    pub fn step(&mut self, d: i32) {
        self.index =
            (self.index as i32 + d).clamp(0, self.results.len().saturating_sub(1) as i32) as usize;
        self.scroll = self
            .scroll
            .min(self.index as f32 * 60.)
            .max((self.index as f32 - 6.) * 60.)
            .clamp(0., self.max);
    }
    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, c: &Canvas, x: f32, y: f32, w: f32, text: &str, id: &str, accent: bool) {
        let over = self.add(x, y, w, 34., id);
        let ink = if c.dark { 0x261812 } else { 0xffffff };
        c.fill(
            x,
            y,
            w,
            34.,
            17.,
            if accent {
                mix(c.accent, c.fg, if over { 0.14 } else { 0. })
            } else if over {
                c.line
            } else {
                c.card
            },
        );
        c.center(
            text,
            x,
            y,
            w,
            34.,
            13.,
            if accent { ink } else { c.fg },
            false,
        )
    }
    fn toggle(&mut self, c: &Canvas, x: f32, y: f32, on: bool, id: &str) {
        let hover = self.add(x - 8., y - 9., 52., 38., id);
        self.switches.draw(c, x, y, on, id, hover)
    }
    pub fn draw(&mut self, c: &Canvas, s: &Value, folders: &[String]) {
        self.hits.clear();
        self.results.clear();
        let w = c.w;
        let h = c.h;
        c.fill(0., 0., w, h, 19., c.bg);
        c.border(0.5, 0.5, w - 1., h - 1., 19., c.line, 1., 1.);
        let guide = self.guide;
        let x = 222.;
        let width = w - x - 30.;
        let rail = mix(c.bg, c.accent, 0.045);
        c.fill(1., 1., 195., h - 2., 18., rail);
        c.fill(175., 1., 23., h - 2., 0., rail);
        c.snow(34., 37., 13., c.accent);
        c.text("YukiDesk", 58., 17., 120., 39., 20., c.fg, true);
        if let Some(step) = guide {
            c.text("首次设置", 24., 74., 150., 30., 13., c.sub, false);
            for (i, (name, _, _)) in GUIDE.iter().enumerate() {
                let y = 126. + i as f32 * 56.;
                if i + 1 < GUIDE.len() {
                    c.stroke(36., y + 18., 36., y + 72., 1., c.line)
                }
                let hot = self.add(12., y - 5., 172., 43., &format!("step:{i}"));
                c.fill(
                    23.,
                    y + 2.,
                    26.,
                    26.,
                    13.,
                    if i <= step { c.accent } else { c.card },
                );
                c.center(
                    &if i < step {
                        "✓".into()
                    } else {
                        format!("{}", i + 1)
                    },
                    23.,
                    y + 2.,
                    26.,
                    26.,
                    12.,
                    if i <= step { rail } else { c.sub },
                    false,
                );
                c.text(
                    name,
                    61.,
                    y,
                    134.,
                    30.,
                    13.,
                    if i == step || hot { c.fg } else { c.sub },
                    i == step,
                )
            }
            self.button(c, w - 140., 19., 110., "跳过向导", "skip", false);
            if self.picker.is_none() {
                self.button(
                    c,
                    w - 145.,
                    h - 58.,
                    114.,
                    if step == 5 {
                        "完成设置"
                    } else {
                        "下一步"
                    },
                    "next",
                    true,
                );
                if step > 0 {
                    self.button(c, w - 244., h - 58., 90., "上一步", "back", false)
                }
            }
            c.text(
                &format!("第 {} 步，共 6 步", step + 1),
                x,
                h - 58.,
                200.,
                34.,
                13.,
                c.sub,
                false,
            );
        } else {
            let hot = self.add(14., 76., 168., 37., "search");
            c.fill(14., 76., 168., 37., 11., c.card);
            if self.search || hot {
                c.border(14., 76., 168., 37., 11., c.accent, 1., 1.)
            }
            c.icon("\u{e721}", 18., 76., 30., 37., 15., c.sub);
            if self.search && self.editor.is_none() && !self.keys {
                self.input.draw(c, &self.query, [49., 76., 106., 37.], 13.);
            } else {
                c.text(
                    if self.query.is_empty() {
                        "搜索设置     Ctrl F"
                    } else {
                        &self.query
                    },
                    49.,
                    76.,
                    108.,
                    37.,
                    13.,
                    if self.query.is_empty() { c.sub } else { c.fg },
                    false,
                );
            }
            if !self.query.is_empty() {
                let hot_x = self.add(156., 83., 22., 22., "clearSearch");
                if hot_x {
                    c.fill(156., 83., 22., 22., 11., c.line);
                }
                c.icon("\u{e711}", 156., 83., 22., 22., 10., c.sub);
            }
            for (i, (name, icon)) in PAGES.iter().enumerate() {
                let y = 131. + i as f32 * 44.;
                let chosen = i == self.page && self.query.is_empty();
                let hot = self.add(12., y, 174., 39., &format!("page:{i}"));
                if chosen || hot {
                    c.fill(
                        12.,
                        y,
                        174.,
                        39.,
                        11.,
                        if chosen {
                            mix(rail, c.accent, 0.16)
                        } else {
                            c.card
                        },
                    )
                }
                if chosen {
                    // 侧边栏 3px 强调色竖向指示胶囊
                    c.fill(13., y + 9., 3.2, 21., 1.6, c.accent);
                }
                let fg = if chosen { c.accent } else { c.fg };
                c.icon(icon, 23., y, 27., 39., 16., fg);
                c.text(name, 60., y, 110., 39., 14., fg, chosen)
            }
            c.text(
                env!("CARGO_PKG_VERSION"),
                27.,
                h - 52.,
                150.,
                30.,
                12.,
                c.sub,
                false,
            );
            if matches!(self.page, 1..=6) && self.query.is_empty() {
                self.button(c, w - 278., 19., 88., "恢复默认", "resetPage", false);
            }
            self.button(c, w - 182., 19., 92., "设置向导", "guide", false);
            if self.add(w - 55., 18., 36., 36., "close") {
                c.fill(w - 55., 18., 36., 36., 18., c.line)
            }
            c.icon("\u{e711}", w - 55., 18., 36., 36., 14., c.fg);
        }
        if let Some(mut picker) = self.picker.take() {
            picker.draw(self, c, s);
            self.picker = Some(picker);
            return;
        }
        let heading = if let Some(step) = guide {
            GUIDE[step].0.to_owned()
        } else if !self.query.is_empty() {
            "搜索结果".to_owned()
        } else {
            PAGES[self.page].0.to_owned()
        };
        if self.query.is_empty() {
            c.text(&heading, x, 16., width - 260., 42., 23., c.fg, true);
        }
        if self.page == 0 && self.query.is_empty() && guide.is_none() {
            self.overview(c, s, x, width)
        } else {
            let mut y = 77.;
            let end = if guide.is_some() { h - 78. } else { h - 25. };
            let mut list = vec![];
            if let Some(step) = guide {
                c.text(GUIDE[step].1, x, 61., width, 34., 14., c.sub, false);
                y = 112.;
                if step == 0 || step == 1 {
                    self.landscape(c, x, y, width, 126., s);
                    y += 145.
                }
                for item in rows(GUIDE[step].2, s, folders, &self.status, &self.note, true) {
                    let allow = match step {
                        0 => ["?AutoStart", "?RevealOnTopEdge", "?RevealWithHotkey"]
                            .contains(&item.2.as_str()),
                        1 => ["theme", "themePreset", "barStyle", "material", "#Scale", "style"]
                            .contains(&item.2.as_str()),
                        2 => true,
                        3 => item.2.starts_with("layout:") && !item.2.ends_with(':'),
                        4 => matches!(
                            item.2.as_str(),
                            "?ShowClock"
                                | "clockPosition"
                                | "?ShowSeconds"
                                | "?ShowDate"
                                | "?ShowWeekday"
                                | "?ShowClockHolidays"
                                | "#AmbientVolume"
                                | "zone"
                        ),
                        _ => ["gpu", "pawn", "source"].contains(&item.2.as_str()),
                    };
                    if allow {
                        list.push(item)
                    }
                }
                if step == 5 {
                    for k in [
                        "ShowMonitorCpu",
                        "ShowMonitorGpu",
                        "ShowMonitorNetwork",
                        "ShowMonitorMemory",
                    ] {
                        list.push((
                            label(k).into(),
                            "在顶栏显示实时数据".into(),
                            format!("?{k}"),
                        ))
                    }
                }
            } else if !self.query.is_empty() {
                for (page, section) in PAGES.iter().enumerate().skip(1) {
                    for (t, desc, id) in rows(page, s, folders, &self.status, &self.note, true) {
                        if id == "toggleAdvancedGlass" {
                            continue;
                        }
                        if page == 5 && matches!(id.as_str(), "?ShowClock" | "clockPosition") {
                            continue;
                        }
                        let alias = match id.as_str() {
                            "drop" => "拖放 复制 移动 剪切",
                            "folderView" => "小文件夹 竖向 网格 分页 图标 滚动",
                            "pawn" => "CPU 温度 传感器 驱动",
                            "source" => "播放器 歌名 封面 媒体控制 Windows 媒体会话",
                            "material" => "液态玻璃 模糊 毛玻璃",
                            "themePreset" => "配色 主题 极光 抹茶 玄墨 暮紫 Fluent",
                            "accentSource" => "强调色 壁纸 取色 系统",
                            "barStyle" => "多岛 分段 悬浮 长岛 贴边 胶囊 形态",
                            "uiFont" => "字体 排版",
                            "?AutoStart" => "开机自启 启动项",
                            "hotkey" => "热键 唤出",
                            _ => "",
                        };
                        if files::matches(&format!("{t} {desc} {alias} {id}"), &self.query) {
                            list.push((t, format!("{}   ·   {desc}", section.0), id))
                        }
                    }
                }
                self.results = list.iter().map(|a| a.2.clone()).collect();
                c.text(
                    &format!("搜索结果  ·  {} 项", list.len()),
                    x,
                    16.,
                    width - 200.,
                    42.,
                    23.,
                    c.fg,
                    true,
                );
                if list.is_empty() {
                    c.center(
                        "没有匹配的设置，试试「拖入」「多岛」或「时钟」",
                        x,
                        170.,
                        width,
                        60.,
                        15.,
                        c.sub,
                        false,
                    )
                }
            } else {
                // 外观页顶部实时呈现真·所见即所得光学预览舞台
                if self.page == 2 {
                    self.landscape(c, x, y, width, 118., s);
                    y += 130.;
                }
                list = rows(
                    self.page,
                    s,
                    folders,
                    &self.status,
                    &self.note,
                    self.advanced_glass,
                );
            }
            let height = end - y;
            self.max = (list.len() as f32 * 60. - height).max(0.);
            self.scroll = self.scroll.clamp(0., self.max);
            if self.max > 0. {
                let thumb = (height * height / (height + self.max)).max(28.);
                self.scroll_travel = (height - thumb).max(1.);
                let ty = y + (height - thumb) * self.scroll / self.max;
                let hot_sb = self.add(w - 22., y, 16., height, "scrollbar")
                    || self.scroll_drag.is_some();
                let sb_w = if hot_sb { 6. } else { 3.5 };
                let sb_x = w - 12. - sb_w * 0.5;
                if hot_sb {
                    c.tint(sb_x, y, sb_w, height, sb_w * 0.5, c.fg, 0.08);
                }
                c.fill(
                    sb_x,
                    ty,
                    sb_w,
                    thumb,
                    sb_w * 0.5,
                    if hot_sb {
                        c.accent
                    } else {
                        mix(c.line, c.sub, 0.35)
                    },
                )
            }
            c.clip(x - 1., y, width + 2., height);
            self.switches.clip = Some((y, height));
            let first_hit = self.hits.len();
            let top = y;
            y -= self.scroll;
            for (i, (t, d, id)) in list.into_iter().enumerate() {
                if y + 57. >= top && y < end {
                    let hot = self.add(x, y, width, 57., &id);
                    let focus = !self.query.is_empty() && self.index == i;
                    c.fill(
                        x,
                        y,
                        width,
                        57.,
                        12.,
                        if hot || focus {
                            mix(c.card, c.accent, 0.09)
                        } else {
                            c.card
                        },
                    );
                    if focus {
                        c.border(x + 0.5, y + 0.5, width - 1., 56., 11., c.accent, 1., 1.)
                    }
                    let text_limit = if id.starts_with("layout:") && guide.is_none() {
                        width - 280.
                    } else if id.strip_prefix('#').and_then(slider_spec).is_some() {
                        width - 255.
                    } else {
                        width - 183.
                    };
                    c.text(&t, x + 17., y + 5., text_limit, 26., 14., c.fg, false);
                    c.text(&d, x + 17., y + 29., text_limit + 6., 21., 12., c.sub, false);
                    let right = x + width;
                    if let Some(k) = id.strip_prefix('?') {
                        self.toggle(c, right - 56., y + 18., s.yes(k), &id)
                    } else if let Some(k) = id.strip_prefix('#')
                        && let Some((min, max, _)) = slider_spec(k)
                    {
                        // 行内精细滑块：支持拖动实时同步 + 右侧数字点击精确键盘手输
                        let track_x = right - 224.;
                        let track_w = 120.;
                        let cy = y + 28.5;
                        let frac = ((s.dec(k) as f64 - min) / (max - min).max(1e-6))
                            .clamp(0., 1.) as f32;
                        let sl_id = format!("slider:{k}");
                        let dragging_this = self
                            .slider_drag
                            .as_ref()
                            .is_some_and(|(dk, ..)| dk == k);
                        let sl_hot =
                            self.add(track_x - 8., y + 10., track_w + 16., 37., &sl_id)
                                || dragging_this;
                        c.fill(track_x, cy - 2.5, track_w, 5., 2.5, c.line);
                        if frac > 0. {
                            c.fill(track_x, cy - 2.5, track_w * frac, 5., 2.5, c.accent);
                        }
                        let kr = if sl_hot { 7.5 } else { 5.8 };
                        let kx = track_x + track_w * frac;
                        c.fill(kx - kr, cy - kr, kr * 2., kr * 2., kr, c.accent);
                        c.fill(kx - 2.2, cy - 2.2, 4.4, 4.4, 2.2, c.card);
                        let val = value(s, &id);
                        if dragging_this {
                            // 行内滑块 Pro：拖动时旋钮上方实时呈现数值气泡
                            let bw = (c.measure_num(&val, 11.).ceil() + 14.).max(34.);
                            let bx = (kx - bw * 0.5).clamp(track_x - 6., track_x + track_w - bw + 6.);
                            let by = y + 2.;
                            c.fill(bx, by, bw, 18., 9., c.accent);
                            c.center_num(
                                &val,
                                bx,
                                by,
                                bw,
                                18.,
                                10.5,
                                if c.dark { 0x1e1814 } else { 0xffffff },
                                true,
                            );
                        }
                        c.center_num(&val, right - 94., y, 62., 57., 13., c.accent, false);
                        c.icon("\u{e76c}", right - 34., y, 22., 57., 11., c.sub);
                    } else {
                        let val = value(s, &id);
                        if id.starts_with("layout:") {
                            let parts: Vec<&str> = id.split(':').collect();
                            let mod_id = parts.get(1).copied().unwrap_or("");
                            let k = parts.get(2).copied().unwrap_or("");
                            // 非向导模式下提供原地 [左][中][右] 与 [↑][↓] 快速重排控件
                            if guide.is_none() && !mod_id.is_empty() {
                                let zone = s
                                    .items("BarLayout")
                                    .iter()
                                    .find(|v| v.str("Id") == mod_id)
                                    .map_or(0, |v| v.num("Zone"));
                                for (zi, zlabel) in ["左", "中", "右"].iter().enumerate() {
                                    let bx = right - 260. + zi as f32 * 30.;
                                    let bid = format!("qlayout:{mod_id}:{zi}");
                                    let bhot = self.add(bx, y + 15., 27., 27., &bid);
                                    let sel = zone == zi as i32;
                                    c.fill(
                                        bx,
                                        y + 15.,
                                        27.,
                                        27.,
                                        8.,
                                        if sel {
                                            mix(c.card, c.accent, 0.24)
                                        } else if bhot {
                                            c.line
                                        } else {
                                            c.bg
                                        },
                                    );
                                    c.center(
                                        zlabel,
                                        bx,
                                        y + 15.,
                                        27.,
                                        27.,
                                        11.,
                                        if sel { c.accent } else { c.sub },
                                        sel,
                                    );
                                }
                                for (oi, (glyph, dir)) in
                                    [("\u{e70e}", "earlier"), ("\u{e70d}", "later")]
                                        .iter()
                                        .enumerate()
                                {
                                    let bx = right - 162. + oi as f32 * 30.;
                                    let bid = format!("qlayout:{mod_id}:{dir}");
                                    let bhot = self.add(bx, y + 15., 26., 27., &bid);
                                    c.fill(
                                        bx,
                                        y + 15.,
                                        26.,
                                        27.,
                                        8.,
                                        if bhot { c.line } else { c.bg },
                                    );
                                    c.icon(glyph, bx, y + 15., 26., 27., 10., c.fg);
                                }
                            }
                            if !k.is_empty() {
                                self.toggle(c, right - 85., y + 18., s.yes(k), &format!("?{k}"))
                            }
                        } else if matches!(id.as_str(), "drop" | "folderView") {
                            let (choices, key) = if id == "drop" {
                                (["移动", "复制"], "CopyOnFolderDrop")
                            } else {
                                (["竖向", "分页"], "FolderCompact")
                            };
                            for (j, text) in choices.iter().enumerate() {
                                let l = right - 142. + 63. * j as f32;
                                let selected = s.yes(key) == (j == 1);
                                let hot = self.add(l, y + 12., 62., 33., &format!("{id}:{j}"));
                                c.fill(
                                    l,
                                    y + 12.,
                                    62.,
                                    33.,
                                    12.,
                                    if selected {
                                        mix(c.card, c.accent, 0.2)
                                    } else if hot {
                                        c.line
                                    } else {
                                        c.bg
                                    },
                                );
                                c.center(
                                    text,
                                    l,
                                    y + 12.,
                                    62.,
                                    33.,
                                    13.,
                                    if selected { c.accent } else { c.sub },
                                    selected,
                                )
                            }
                        } else if !val.is_empty() {
                            c.center(&val, right - 160., y, 122., 57., 13., c.accent, false);
                            if let Some(k) = id.strip_prefix('$') {
                                c.fill(right - 155., y + 20., 16., 16., 8., s.rgb(k))
                            }
                        }
                        if !matches!(id.as_str(), "drop" | "folderView") {
                            let glyph = if id == "toggleAdvancedGlass" {
                                if self.advanced_glass {
                                    "\u{e70e}"
                                } else {
                                    "\u{e70d}"
                                }
                            } else {
                                "\u{e76c}"
                            };
                            c.icon(glyph, right - 37., y, 25., 57., 12., c.sub)
                        }
                    }
                }
                y += 60.;
            }
            c.unclip();
            // 整行和其中的开关、选项都只在可见范围内响应，避免截走向导按钮的点击。
            for hit in &mut self.hits[first_hit..] {
                let [_, y, _, h] = hit.r;
                hit.r[1] = y.max(top);
                hit.r[3] = ((y + h).min(end) - hit.r[1]).max(0.);
            }
        }
        // 窗口右下角自由缩放手柄（向导与弹窗外可见）
        if guide.is_none() && self.editor.is_none() && !self.keys {
            let hot_r = self.add(w - 22., h - 22., 22., 22., "resizeCorner");
            let col = if hot_r { c.accent } else { c.line };
            c.stroke(w - 13., h - 5., w - 5., h - 13., 1.2, col);
            c.stroke(w - 9., h - 5., w - 5., h - 9., 1.2, col);
        }
        c.offset(0., 0.);
        if self.editor.is_some() || self.keys {
            self.hits.clear();
            c.tint(0., 0., w, h, 18., 0x0a0708, 0.55);
            let is_color = self
                .editor
                .as_ref()
                .is_some_and(|e| e.id.starts_with('$'));
            let box_h = if is_color { 392. } else { 190. };
            let (x, y) = (w * 0.5 - 239., h * 0.5 - box_h * 0.5);
            c.draw_surface(x, y, 478., box_h, 18., 2.6, 0.98);
            let (title, v, edit_key) = if let Some(e) = &self.editor {
                (e.title.clone(), e.value.clone(), e.id.clone())
            } else {
                (
                    "按下新的快捷键".to_owned(),
                    "例如 Ctrl + Alt + Y，按 Esc 取消".to_owned(),
                    String::new(),
                )
            };
            c.text(&title, x + 24., y + 13., 425., 40., 16., c.fg, true);
            let mut input_y = y + 63.;
            if is_color {
                let parsed_rgb = u32::from_str_radix(v.trim().trim_start_matches('#'), 16)
                    .ok()
                    .filter(|_| v.trim().trim_start_matches('#').len() == 6);
                let cur_rgb = parsed_rgb.unwrap_or(c.accent);
                let (cur_h, cur_s, cur_v) = crate::draw::rgb_to_hsv(cur_rgb);
                if self.color_drag.is_none() && cur_s > 0.08 && cur_v > 0.08 {
                    self.hsv_hue = cur_h;
                }
                let hue = self.hsv_hue;

                // 12 精选快捷色块
                for (si, hex) in SWATCHES.iter().enumerate() {
                    let sx = x + 24. + (si as f32) * 32.5;
                    let sy = y + 58.;
                    let rgb = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
                    let hot = self.add(sx - 2., sy - 2., 28., 28., &format!("swatch:{hex}"));
                    c.fill(sx, sy, 24., 24., 12., rgb);
                    if hot || v.eq_ignore_ascii_case(hex) {
                        c.border(sx - 2., sy - 2., 28., 28., 14., c.accent, 0.95, 1.8);
                    } else {
                        c.border(sx, sy, 24., 24., 12., c.fg, 0.2, 1.);
                    }
                }

                // 2D HSV 饱和度/明度色盘（18×10 平滑网格，点击与拖动连续取色）
                let sv_x = x + 24.;
                let sv_y = y + 96.;
                let sv_w = 368.;
                let sv_h = 112.;
                self.add(sv_x, sv_y, sv_w, sv_h, "colorSV");
                let clipped_sv = c.push_rounded_clip(sv_x, sv_y, sv_w, sv_h, 10.);
                let cols = 18usize;
                let rows = 10usize;
                let cw = sv_w / cols as f32;
                let ch = sv_h / rows as f32;
                for r in 0..rows {
                    let vv = 1. - (r as f32 + 0.5) / rows as f32;
                    for col in 0..cols {
                        let ss = (col as f32 + 0.5) / cols as f32;
                        let cell_rgb = crate::draw::hsv_to_rgb(hue, ss, vv);
                        c.fill(
                            sv_x + col as f32 * cw,
                            sv_y + r as f32 * ch,
                            cw + 0.8,
                            ch + 0.8,
                            0.,
                            cell_rgb,
                        );
                    }
                }
                if clipped_sv {
                    c.pop_rounded_clip();
                }
                c.border(sv_x, sv_y, sv_w, sv_h, 10., c.fg, 0.22, 1.);
                let dot_x = sv_x + cur_s.clamp(0., 1.) * sv_w;
                let dot_y = sv_y + (1. - cur_v.clamp(0., 1.)) * sv_h;
                c.fill(dot_x - 6.5, dot_y - 6.5, 13., 13., 6.5, cur_rgb);
                c.border(dot_x - 6.5, dot_y - 6.5, 13., 13., 6.5, 0xffffff, 0.95, 2.);

                // 右侧竖向彩虹色相滑条（Hue 0..360）
                let hx = x + 404.;
                let hy = sv_y;
                let hw = 48.;
                let hh = sv_h;
                self.add(hx, hy, hw, hh, "colorHue");
                let clipped_h = c.push_rounded_clip(hx, hy, hw, hh, 10.);
                for step in 0..24 {
                    let sh = step as f32 * (360. / 24.);
                    let seg_h = hh / 24.;
                    c.fill(
                        hx,
                        hy + step as f32 * seg_h,
                        hw,
                        seg_h + 0.8,
                        0.,
                        crate::draw::hsv_to_rgb(sh, 1., 1.),
                    );
                }
                if clipped_h {
                    c.pop_rounded_clip();
                }
                c.border(hx, hy, hw, hh, 10., c.fg, 0.22, 1.);
                let hy_ind = hy + (hue / 360.).clamp(0., 1.) * hh;
                c.fill(hx - 2., hy_ind - 3., hw + 4., 6., 3., 0xffffff);
                c.border(hx - 2., hy_ind - 3., hw + 4., 6., 3., 0x18161a, 0.55, 1.);

                // 壁纸主色吸取 + WCAG 2.1 对比度实时徽标 + 一键校准
                let bar_y = y + 220.;
                let wp_hot = self.add(x + 24., bar_y, 128., 28., "swatch:wallpaper");
                c.fill(
                    x + 24.,
                    bar_y,
                    128.,
                    28.,
                    10.,
                    if wp_hot { c.line } else { c.card },
                );
                c.center("吸取壁纸主色", x + 24., bar_y, 128., 28., 11.5, c.accent, false);

                if matches!(edit_key.as_str(), "$ThemeColor" | "$ThemeTextColor") {
                    let pair_rgb = if edit_key == "$ThemeTextColor" {
                        s.rgb("ThemeColor")
                    } else {
                        s.rgb("ThemeTextColor")
                    };
                    let ratio = crate::draw::wcag_contrast(cur_rgb, pair_rgb);
                    let (badge_txt, badge_col) = if ratio >= 7.0 {
                        (format!("WCAG {ratio:.1}:1 AAA"), 0x22c55e)
                    } else if ratio >= 4.5 {
                        (format!("WCAG {ratio:.1}:1 AA"), c.accent)
                    } else {
                        (format!("对比偏低 {ratio:.1}:1"), 0xef4444)
                    };
                    c.tint(x + 160., bar_y, 146., 28., 10., badge_col, 0.16);
                    c.center(&badge_txt, x + 160., bar_y, 146., 28., 11.5, badge_col, true);

                    let cal_hot = self.add(x + 314., bar_y, 98., 28., "swatch:calibrate");
                    c.fill(
                        x + 314.,
                        bar_y,
                        98.,
                        28.,
                        10.,
                        if cal_hot { c.line } else { c.card },
                    );
                    c.center("自动校准", x + 314., bar_y, 98., 28., 11.5, c.fg, false);
                } else {
                    c.text(
                        "支持拖动色盘、点击色块或手动输入十六进制",
                        x + 160.,
                        bar_y,
                        254.,
                        28.,
                        11.5,
                        c.sub,
                        false,
                    );
                }

                // 实时预览圆片
                c.fill(x + 422., bar_y, 30., 28., 10., cur_rgb);
                c.border(x + 422., bar_y, 30., 28., 10., c.fg, 0.25, 1.);

                input_y = y + 260.;
            }
            c.fill(x + 24., input_y, 430., 44., 9., c.card);
            if self.keys {
                c.text(&v, x + 37., input_y, 403., 44., 14., c.sub, false);
            } else {
                self.input.draw(c, &v, [x + 37., input_y, 403., 44.], 14.);
                self.add(x + 24., input_y, 430., 44., "edit");
            }
            self.button(c, x + 252., y + box_h - 59., 94., "取消", "cancel", false);
            if !self.keys {
                self.button(c, x + 358., y + box_h - 59., 94., "保存", "accept", true)
            }
        }
        // 应用内 Toast 轻提示条（到期后自动清空，避免永驻死帧）
        let mut toast_done = false;
        if let Some((msg, at)) = &self.toast {
            let elapsed = at.elapsed().as_secs_f32();
            if elapsed < 2.6 {
                let alpha = if elapsed < 0.16 {
                    elapsed / 0.16
                } else if elapsed > 2.15 {
                    ((2.6 - elapsed) / 0.45).clamp(0., 1.)
                } else {
                    1.
                };
                c.draw_toast(msg, alpha);
            } else {
                toast_done = true;
            }
        }
        if toast_done {
            self.toast = None;
        }
    }
    fn overview(&mut self, c: &Canvas, s: &Value, x: f32, width: f32) {
        self.landscape(c, x, 77., width, 144., s);
        c.text("快速切换", x, 234., 180., 36., 16., c.fg, true);
        for (i, (title, desc, bits)) in PRESETS.iter().enumerate() {
            let w = (width - 30.) / 4.;
            let l = x + i as f32 * (w + 10.);
            let chosen = MODS
                .iter()
                .zip(bits.bytes())
                .all(|(k, b)| s.yes(k) == (b == b'1'));
            let hot = self.add(l, 277., w, 74., &format!("preset:{i}"));
            c.fill(
                l,
                277.,
                w,
                74.,
                13.,
                if hot || chosen {
                    mix(c.card, c.accent, 0.09)
                } else {
                    c.card
                },
            );
            if chosen {
                c.border(l + 0.5, 277.5, w - 1., 73., 13., c.accent, 1., 1.);
            }
            c.text(
                title,
                l + 15.,
                287.,
                w - 46.,
                24.,
                15.,
                if chosen { c.accent } else { c.fg },
                true,
            );
            c.icon(
                ["\u{e81c}", "\u{e80f}", "\u{e8d6}", "\u{e9d9}"][i],
                l + w - 39.,
                287.,
                26.,
                24.,
                15.,
                c.accent,
            );
            c.text(desc, l + 15., 313., w - 22., 24., 12., c.sub, false);
        }
        for (i, (id, sym, active)) in [
            ("undo", "\u{e7a7}", !self.undo.is_empty()),
            ("redo", "\u{e7a6}", !self.redo.is_empty()),
        ]
        .iter()
        .enumerate()
        {
            let l = x + width - 73. + i as f32 * 39.;
            if *active && self.add(l, 236., 34., 32., id) {
                c.fill(l, 236., 34., 32., 12., c.line)
            }
            c.icon(
                sym,
                l,
                236.,
                34.,
                32.,
                16.,
                if *active {
                    c.fg
                } else {
                    mix(c.sub, c.line, 0.45)
                },
            )
        }
        c.text("常用模块", x, 364., 200., 34., 16., c.fg, true);
        self.add(x + width - 110., 364., 110., 34., "page:5");
        c.text(
            "调整布局   ›",
            x + width - 82.,
            364.,
            82.,
            34.,
            13.,
            c.accent,
            false,
        );
        for (i, k) in MODS.iter().enumerate() {
            let w = (width - 20.) / 3.;
            let l = x + (w + 10.) * (i % 3) as f32;
            let top = 404. + (i / 3) as f32 * 52.;
            let id = format!("?{k}");
            let over = self.add(l, top, w, 44., &id);
            c.fill(
                l,
                top,
                w,
                44.,
                11.,
                if over {
                    mix(c.card, c.accent, 0.09)
                } else {
                    c.card
                },
            );
            c.text(label(k), l + 15., top, w - 79., 44., 14., c.fg, false);
            self.toggle(c, l + w - 52., top + 12., s.yes(k), &id);
        }
    }
}
struct SceneryEntry {
    id: u64,
    pw: u32,
    ph: u32,
    dark: bool,
    dpi_bits: u32,
    bytes: Vec<u8>,
}

thread_local! {
    static SCENERY_CACHE: std::cell::RefCell<Vec<SceneryEntry>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn clear_scenery_cache() {
    SCENERY_CACHE.with(|slot| slot.borrow_mut().clear());
}

impl Settings {
    fn landscape(&mut self, c: &Canvas, x: f32, y: f32, w: f32, h: f32, s: &Value) {
        self.bar_preview(c, [x, y, w, h], s, None);
    }
    fn scenery_paint(c: &Canvas, [x, y, w, h]: [f32; 4], dark: bool) {
        let (sky, low, far, near, front, sun) = if dark {
            (0x2f304c, 0xf2a778, 0x9b646f, 0x573f5c, 0x302a40, 0xffdfb2)
        } else {
            (0xffcfaa, 0xffedce, 0xf3ab83, 0xd67856, 0x904438, 0xfff7d5)
        };
        c.fill(x, y, w, h, 16., sky);
        for i in 0..90 {
            let f = i as f32 / 90.;
            let t = f * h * 0.8;
            let j = (16. - t).max(0.);
            let inset = 16. - (256. - j * j).sqrt();
            c.fill(
                x + inset,
                y + t,
                w - 2. * inset,
                h / 112. + 0.6,
                0.,
                mix(sky, low, f),
            );
        }
        let sun_x = x + w * 0.68;
        let sun_y = y + h * 0.55;
        for j in (0..7).rev() {
            let r = 26. + j as f32 * 5.;
            c.tint(
                sun_x - r,
                sun_y - r,
                2. * r,
                2. * r,
                r,
                sun,
                if j == 0 { 1. } else { 0.067 },
            )
        }
        if dark {
            for j in 0..40 {
                let px = x + 18. + ((j * 157) % 608) as f32;
                let py = y + 5. + ((j * 73) % 58) as f32;
                c.tint(px, py, 1.5, 1.5, 1., 0xfff5d3, 0.7)
            }
        }
        for (i, color) in [far, near, front].iter().enumerate() {
            let k = i as f32;
            let mut u = 0.;
            while u < w {
                let f = u / w;
                let mountain = (f * 10. + k * 2.5).sin() * 0.087
                    + (f * 23. - k * 5.).cos() * 0.032
                    + (f * 50. + k).sin() * 0.013
                    + (f * 136. + k).sin() * 0.004;
                let t = h * (0.60 + k * 0.153 + mountain - 0.21 * (2. * f - 1.).abs());
                let q = (16. - u.min(w - u)).max(0.);
                let base = h - 16. + (256. - q * q).sqrt();
                c.fill(x + u, y + t, 1.4, base - t, 0., *color);
                if i == 2 && u > 7. && u < w - 7. && u % 5. == 0. && !(0.34..0.78).contains(&f) {
                    let height = (7. + 7. * (u * 1.68).cos().abs() + 7. * (u * 0.165).sin())
                        * (2. * f - 1.).abs();
                    for j in 0..3 {
                        let a = height * (0.12 + j as f32 * 0.06);
                        let b = y + t - height + j as f32 * height * 0.25;
                        for dx in [-1., 1.] {
                            c.stroke(
                                x + u + 0.8,
                                b,
                                x + u + dx * a,
                                b + height * 0.55,
                                a * 0.82,
                                *color,
                            )
                        }
                    }
                }
                u += 1.;
            }
        }
        for (dx, dy, size) in [(-94., -6., 5.), (-73., -13., 4.), (-60., -3., 3.)] {
            let u = sun_x + dx;
            let v = sun_y + dy;
            c.stroke(u - size, v, u, v + 2., 1., near);
            c.stroke(u, v + 2., u + size, v - 1., 1., near);
        }
    }
    fn scenery(c: &Canvas, [x, y, w, h]: [f32; 4], dark: bool) {
        let pw = (w * c.dpi).round().max(1.) as u32;
        let ph = (h * c.dpi).round().max(1.) as u32;
        let dpi_bits = c.dpi.to_bits();
        let hit = SCENERY_CACHE.with(|slot| {
            let mut cache = slot.borrow_mut();
            if let Some(e) = cache
                .iter()
                .find(|e| e.pw == pw && e.ph == ph && e.dark == dark && e.dpi_bits == dpi_bits)
            {
                c.image_cached(e.id, &e.bytes, e.pw, e.ph, x, y, w, h);
                return true;
            }
            if let Ok(off) = Canvas::new(pw as i32, ph as i32, c.dpi) {
                off.start();
                Self::scenery_paint(&off, [0., 0., w, h], dark);
                if off.end().is_ok() {
                    if cache.len() >= 4 {
                        cache.remove(0);
                    }
                    let id = crate::draw::next_bitmap_id();
                    let bytes = off.dib.bytes().to_vec();
                    c.image_cached(id, &bytes, pw, ph, x, y, w, h);
                    cache.push(SceneryEntry {
                        id,
                        pw,
                        ph,
                        dark,
                        dpi_bits,
                        bytes,
                    });
                    return true;
                }
            }
            false
        });
        if !hit {
            Self::scenery_paint(c, [x, y, w, h], dark);
        }
    }
    fn bar_preview(
        &mut self,
        c: &Canvas,
        bounds: [f32; 4],
        s: &Value,
        position: Option<(&str, usize)>,
    ) {
        let [x, y, w, h] = bounds;
        let pw = (w * c.dpi).round().max(1.) as u32;
        let ph = (h * c.dpi).round().max(1.) as u32;
        let bw = pw.min(960);
        let bh = ph.min(300);
        let glass_mode = s.num("PillMaterial") >= 3;
        let blur = if glass_mode {
            ((s.dec("GlassBlurRadius").clamp(4., 40.) * 0.16).round() as usize).max(2)
        } else {
            0
        };
        let wp_epoch = crate::glass::wallpaper_epoch();
        // 按 (壁纸纪元, 宽高, 模糊半径) 缓存真实壁纸与高斯模糊帧，告别鼠标悬停每帧重算 3 趟模糊。
        if self.preview_real_wp {
            let need_rebuild = self.preview_cache.as_ref().is_none_or(|pc| {
                pc.wp_epoch != wp_epoch
                    || pc.bw != bw
                    || pc.bh != bh
                    || (glass_mode && (pc.frame.is_none() || pc.blur != blur))
            });
            if need_rebuild {
                if let Some(bg) = crate::glass::wallpaper_preview_slice(bw, bh) {
                    let frame = glass_mode
                        .then(|| crate::glass::Frame::from_bgra_preview(&bg, bw, bh, blur));
                    let wp_id = self
                        .preview_cache
                        .as_ref()
                        .map_or_else(crate::draw::next_bitmap_id, |pc| pc.wp_id);
                    self.preview_cache = Some(PreviewCache {
                        wp_epoch,
                        bw,
                        bh,
                        blur,
                        wp_id,
                        wp_bytes: bg,
                        frame,
                    });
                } else {
                    self.preview_cache = None;
                }
            }
        } else {
            self.preview_cache = None;
        }
        if let Some(pc) = &self.preview_cache {
            let clipped = c.push_rounded_clip(x, y, w, h, 16.);
            c.composite_cached(
                pc.wp_id,
                pc.wp_epoch.wrapping_mul(31).wrapping_add(pc.bw as u64),
                &pc.wp_bytes,
                pc.bw,
                pc.bh,
                x,
                y,
                w,
                h,
                1.,
            );
            if clipped {
                c.pop_rounded_clip();
            }
        } else {
            Self::scenery(c, bounds, c.dark);
        }
        let live = self.guide.is_none() && position.is_none();
        let mut zones = [vec![], vec![], vec![]];
        for row in s.items("BarLayout") {
            if let Some(&(id, _, key, _)) = MODULES.iter().find(|a| a.0 == row.str("Id")) {
                if let Some((module, zone)) = position
                    && id == module
                {
                    zones[zone].push(id);
                    continue;
                }
                if !key.is_empty() && !s.yes(key) {
                    continue;
                }
                if (id == "performance" && !s.yes("CombinePerfModules"))
                    || (matches!(id, "network" | "cpu" | "gpu" | "memory")
                        && s.yes("CombinePerfModules"))
                {
                    continue;
                }
                zones[row.num("Zone").clamp(0, 2) as usize].push(id);
            }
        }
        let date = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let clock = format!("{:02}:{:02}", date.wHour, date.wMinute);
        let size = |id: &str| if id == "clock" { 70. } else { 29. };
        let group = |v: &Vec<&str>| v.iter().map(|id| size(id) + 5.).sum::<f32>();
        let bar_style = s.num("BarStyle").clamp(0, 3);
        let pill_r = match s.num("CapsuleRadius") {
            1 => 9.,
            2 => 6.,
            _ => 14.5,
        };
        let glass_frame_present = glass_mode
            && self
                .preview_cache
                .as_ref()
                .is_some_and(|pc| pc.frame.is_some());
        let glass_scale = self
            .preview_cache
            .as_ref()
            .map_or(1., |pc| pc.bw as f32 / w.max(1.));
        let pill_bg = s.rgb("ThemeColor");
        let pill_op = if glass_mode {
            (s.dec("GlassTintOpacity").max(0.24)).min(0.68)
        } else {
            s.dec("ThemeOpacity").clamp(0.25, 0.96)
        };

        // 计算每个胶囊在预览舞台内的位置
        let mut items: Vec<(&str, usize, f32, f32)> = Vec::new();
        let mut offset = 0.;
        for (i, z) in zones.iter().enumerate() {
            let mut left = match i {
                0 => x + 17.,
                1 => x + (w - group(z)) * 0.5,
                _ => x + w - group(z) - 11.,
            };
            left = left.max(offset);
            for id in z {
                let width = size(id);
                if left + width > x + w - 10. {
                    break;
                }
                items.push((*id, i, left, width));
                left += width + 5.;
            }
            offset = left;
        }
        // 按 BarStyle 绘制群岛/悬浮长岛/贴边整条底板
        if bar_style == 1 {
            for zi in 0..3 {
                let mut mn = f32::INFINITY;
                let mut mx = f32::NEG_INFINITY;
                for &(_, _z, l, iw) in items.iter().filter(|it| it.1 == zi) {
                    mn = mn.min(l);
                    mx = mx.max(l + iw);
                }
                if mn.is_finite() {
                    let ix = mn - 3.;
                    let iw = mx - mn + 6.;
                    if glass_frame_present
                        && let Some(frame) =
                            self.preview_cache.as_ref().and_then(|pc| pc.frame.as_ref())
                    {
                        let (bytes, pbw, pbh, _) = frame.render_preview_pill(
                            ix - x,
                            14.,
                            iw,
                            29.,
                            pill_r,
                            s,
                            glass_scale,
                        );
                        c.image(&bytes, pbw, pbh, ix, y + 14., iw, 29.);
                    } else {
                        c.tint(ix, y + 14., iw, 29., pill_r, pill_bg, pill_op);
                    }
                    c.border(ix + 0.5, y + 14.5, iw - 1., 28., pill_r, 0xffffff, 0.35, 1.);
                }
            }
        } else if bar_style == 2 && !items.is_empty() {
            let mn = items.iter().map(|it| it.2).fold(f32::INFINITY, f32::min);
            let mx = items
                .iter()
                .map(|it| it.2 + it.3)
                .fold(f32::NEG_INFINITY, f32::max);
            let ix = mn - 5.;
            let iw = mx - mn + 10.;
            if glass_frame_present
                && let Some(frame) = self.preview_cache.as_ref().and_then(|pc| pc.frame.as_ref())
            {
                let (bytes, pbw, pbh, _) =
                    frame.render_preview_pill(ix - x, 14., iw, 29., pill_r, s, glass_scale);
                c.image(&bytes, pbw, pbh, ix, y + 14., iw, 29.);
            } else {
                c.tint(ix, y + 14., iw, 29., pill_r, pill_bg, pill_op);
            }
            c.border(ix + 0.5, y + 14.5, iw - 1., 28., pill_r, 0xffffff, 0.35, 1.);
        } else if bar_style == 3 {
            let clipped = c.push_rounded_clip(x, y, w, h, 16.);
            if glass_frame_present
                && let Some(frame) = self.preview_cache.as_ref().and_then(|pc| pc.frame.as_ref())
            {
                let (bytes, pbw, pbh, _) =
                    frame.render_preview_pill(0., 0., w, 40., 0., s, glass_scale);
                c.image(&bytes, pbw, pbh, x, y, w, 40.);
            } else {
                c.tint(x, y, w, 40., 0., pill_bg, pill_op.max(0.55));
            }
            c.tint(x, y + 39., w, 1., 0., 0xffffff, 0.25);
            if clipped {
                c.pop_rounded_clip();
            }
        }

        let pill_y = if bar_style == 3 { y + 6. } else { y + 14. };
        for (id, _, left, width) in items {
            let target = match id {
                "folders" => 3,
                "favorites" => 4,
                "settings" => 1,
                "clock" | "performance" | "cpu" | "memory" | "gpu" | "network" | "music" => 6,
                _ => 5,
            };
            let hot =
                live && self.add(left, pill_y, width, 29., &format!("preview:{target}:{id}"));
            if position.is_some_and(|(key, _)| key == id) {
                c.border(
                    left - 2.,
                    pill_y - 2.,
                    width + 4.,
                    33.,
                    pill_r + 2.,
                    0xffffff,
                    0.95,
                    2.,
                );
            }
            if bar_style == 0 {
                if glass_frame_present
                    && let Some(frame) =
                        self.preview_cache.as_ref().and_then(|pc| pc.frame.as_ref())
                {
                    let (bytes, pbw, pbh, _) = frame.render_preview_pill(
                        left - x,
                        pill_y - y,
                        width,
                        29.,
                        pill_r,
                        s,
                        glass_scale,
                    );
                    c.image(&bytes, pbw, pbh, left, pill_y, width, 29.);
                    if hot {
                        c.tint(left, pill_y, width, 29., pill_r, 0xffffff, 0.16);
                    }
                } else {
                    c.tint(
                        left,
                        pill_y,
                        width,
                        29.,
                        pill_r,
                        pill_bg,
                        if hot { (pill_op + 0.18).min(0.98) } else { pill_op },
                    );
                    if glass_mode {
                        c.border(
                            left + 0.5,
                            pill_y + 0.5,
                            width - 1.,
                            28.,
                            pill_r,
                            0xffffff,
                            0.36,
                            1.,
                        );
                    }
                }
            } else if hot {
                c.tint(left, pill_y + 2., width, 25., pill_r.min(12.), 0xffffff, 0.18);
            }
            if id == "settings" {
                c.snow(left + 14.5, pill_y + 14.5, 8., 0xfffafa)
            } else if id == "clock" {
                c.center_num(&clock, left, pill_y, width, 29., 13., 0xffffff, false)
            } else if matches!(id, "cpu" | "gpu") {
                c.center(
                    &id.to_uppercase(),
                    left,
                    pill_y,
                    width,
                    29.,
                    10.,
                    0xffffff,
                    false,
                )
            } else {
                c.icon(
                    Pill {
                        id,
                        ..Default::default()
                    }
                    .symbol(),
                    left,
                    pill_y,
                    width,
                    29.,
                    14.,
                    0xffffff,
                )
            }
        }
        if position.is_some() {
            return;
        }
        let count = MODS.iter().filter(|k| s.yes(k)).count();
        let hot = live && self.add(x + 17., y + h - 43., 181., 28., "page:2");
        c.tint(
            x + 17.,
            y + h - 43.,
            181.,
            28.,
            14.,
            0x201521,
            if hot { 0.85 } else { 0.62 },
        );
        c.center(
            &if live {
                format!("已开启 {count} 项   ·   调整外观   ›")
            } else {
                format!("示例布局   ·   已开启 {count} 项")
            },
            x + 17.,
            y + h - 43.,
            181.,
            28.,
            12.,
            0xffffff,
            false,
        );
        if live {
            let bg_hot = self.add(x + w - 122., y + h - 43., 106., 28., "previewBg");
            c.tint(
                x + w - 122.,
                y + h - 43.,
                106.,
                28.,
                14.,
                0x201521,
                if bg_hot { 0.86 } else { 0.62 },
            );
            c.center(
                if self.preview_real_wp {
                    "切换山景图"
                } else {
                    "真实壁纸预览"
                },
                x + w - 122.,
                y + h - 43.,
                106.,
                28.,
                11.5,
                0xffffff,
                false,
            );
        }
    }
}
