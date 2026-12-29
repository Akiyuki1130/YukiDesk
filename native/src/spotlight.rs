//! Yuki Spotlight 2.0 全局极速生产力中枢：
//! - 完整光标编辑（Left/Right/Home/End/Delete/Ctrl+Backspace/Ctrl+V）与中文 IME 候选框定位；
//! - 科学计算器（四则/幂/括号 + sqrt/sin/cos/tan/ln/log/abs + pi/e）；
//! - 开发者工具：进制转换（0x/0b/0o）、单位换算（km/mi/c/f/gb/mb/kg/lb）、Unix 时间戳（ts）、UUID v4；
//! - 已打开桌面窗口瞬时切换（`w ` 前缀或按标题直搜）；
//! - 多搜索引擎快捷前缀（`g ` Google / `gh ` GitHub / `bd ` 百度 / `b ` B站 / `zh ` 知乎）；
//! - 剪贴板历史、小文件夹文件、常用项、开始菜单应用异步预热 + Frecency MRU 频次加权排序。
use crate::{
    clipboard::{ClipKind, ClipboardHistory},
    config::Pref,
    draw::{Canvas, mix},
    files, os,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::*,
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG},
    UI::{
        Input::{
            Ime::{
                CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT, COMPOSITIONFORM, ImmGetContext,
                ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
            },
            KeyboardAndMouse::*,
        },
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Debug)]
pub enum SpotAction {
    OpenPath(String),
    CopyText(String),
    CopyClip(u64),
    SettingsPage(usize),
    Power(usize),
    Preset(usize),
    ToggleShelf,
    ToggleClipboard,
    ToggleFocus,
    ToggleTheme,
    FocusWindow(isize),
    OpenUrl(String),
    WebSearch(String),
}

#[derive(Clone, Debug)]
pub struct SpotItem {
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub glyph: &'static str,
    pub badge_color: Option<u32>,
    pub action: SpotAction,
}

static START_APPS: OnceLock<Vec<(String, String)>> = OnceLock::new();
static START_APPS_WARMING: AtomicBool = AtomicBool::new(false);
static INDEX_DIRTY: AtomicBool = AtomicBool::new(false);

fn start_apps_cached(wake: isize) -> &'static [(String, String)] {
    if let Some(list) = START_APPS.get() {
        return list.as_slice();
    }
    warm_start_apps_async(wake);
    &[]
}

pub fn warm_start_apps_async(wake: isize) {
    if START_APPS.get().is_some() || START_APPS_WARMING.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("YukiDesk StartApps".into())
        .spawn(move || {
            let _ = START_APPS.set(scan_start_menu());
            START_APPS_WARMING.store(false, Ordering::Release);
            INDEX_DIRTY.store(true, Ordering::Release);
            if wake != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(wake as *mut _)),
                        crate::WM_WAKE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
}

fn scan_start_menu() -> Vec<(String, String)> {
    let mut roots = Vec::new();
    if let Ok(pd) = env::var("ProgramData") {
        roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = env::var("APPDATA") {
        roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    let mut apps = Vec::new();
    let mut stack = roots;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if stack.len() < 128 {
                    stack.push(p);
                }
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
            {
                let lower = stem.to_ascii_lowercase();
                if lower.contains("uninstall") || stem.contains("卸载") || stem.contains("帮助")
                {
                    continue;
                }
                if !apps
                    .iter()
                    .any(|(n, _): &(String, String)| n.eq_ignore_ascii_case(stem))
                {
                    apps.push((stem.to_owned(), p.to_string_lossy().into_owned()));
                }
            }
            if apps.len() >= 320 {
                return apps;
            }
        }
    }
    apps
}

/// 枚举当前桌面可见的顶层窗口（排除 YukiDesk 自身与无标题工具窗）。
fn enum_open_windows(self_hwnd: HWND) -> Vec<(isize, String)> {
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> windows_core::BOOL {
        unsafe {
            let data = &mut *(lparam.0 as *mut (HWND, Vec<(isize, String)>));
            if hwnd == data.0 || !IsWindowVisible(hwnd).as_bool() {
                return true.into();
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 {
                return true.into();
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return true.into();
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 || len > 256 {
                return true.into();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = GetWindowTextW(hwnd, &mut buf) as usize;
            let title = String::from_utf16_lossy(&buf[..got]).trim().to_owned();
            if !title.is_empty()
                && !title.starts_with("YukiDesk")
                && title != "Program Manager"
                && title != "Windows Input Experience"
            {
                data.1.push((hwnd.0 as isize, title));
            }
            (data.1.len() < 48).into()
        }
    }
    let mut state = (self_hwnd, Vec::<(isize, String)>::new());
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM((&raw mut state) as isize));
    }
    state.1
}

/// 标准 UTF-8 URL percent-encoding。
pub fn url_encode(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for b in q.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else if *b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 生成标准随机 UUID v4。
fn generate_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let ok = unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG).is_ok() };
    if !ok {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        b.copy_from_slice(&nanos.to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

/// 进制解析（`0x...` / `0b...` / `0o...`）。
fn eval_radix(q: &str) -> Option<(String, String)> {
    let s = q.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))
        && !hex.is_empty()
        && let Ok(v) = u64::from_str_radix(hex, 16)
    {
        return Some((
            format!("{v}"),
            format!("十六进制 0x{hex}  ·  Bin 0b{v:b}  ·  回车复制十进制"),
        ));
    }
    if let Some(bin) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B"))
        && !bin.is_empty()
        && let Ok(v) = u64::from_str_radix(bin, 2)
    {
        return Some((
            format!("{v}"),
            format!("二进制 0b{bin}  ·  Hex 0x{v:X}  ·  回车复制十进制"),
        ));
    }
    if let Some(oct) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O"))
        && !oct.is_empty()
        && let Ok(v) = u64::from_str_radix(oct, 8)
    {
        return Some((
            format!("{v}"),
            format!("八进制 0o{oct}  ·  Hex 0x{v:X}  ·  回车复制十进制"),
        ));
    }
    None
}

/// 常用单位换算（例如 `100km to mi`、`32c to f`、`2gb to mb`、`180cm to in`）。
pub fn eval_unit_convert(q: &str) -> Option<(String, String)> {
    let lower = q.trim().to_ascii_lowercase();
    let (left, right) = lower
        .split_once(" to ")
        .or_else(|| lower.split_once(" in "))?;
    let to_unit = right.trim();
    let left = left.trim();
    let split = left
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+')?;
    let num: f64 = left[..split].trim().parse().ok()?;
    if !num.is_finite() {
        return None;
    }
    let from_unit = left[split..].trim();
    if from_unit.is_empty() || to_unit.is_empty() {
        return None;
    }
    // 温度换算
    let temp = match (from_unit, to_unit) {
        ("c", "f") => Some((num * 9. / 5. + 32., "°F")),
        ("f", "c") => Some(((num - 32.) * 5. / 9., "°C")),
        ("c", "k") => Some((num + 273.15, "K")),
        ("k", "c") => Some((num - 273.15, "°C")),
        _ => None,
    };
    if let Some((res, sym)) = temp {
        if !res.is_finite() {
            return None;
        }
        let txt = format!("{res:.2}").trim_end_matches('0').trim_end_matches('.').to_owned();
        return Some((format!("{txt} {sym}"), format!("温度换算：{left} → {txt} {sym}")));
    }
    // 长度（基准：米）
    let len_m = |u: &str| match u {
        "mm" => Some(0.001),
        "cm" => Some(0.01),
        "m" => Some(1.0),
        "km" => Some(1000.0),
        "in" => Some(0.0254),
        "ft" => Some(0.3048),
        "mi" => Some(1609.344),
        _ => None,
    };
    if let (Some(f), Some(t)) = (len_m(from_unit), len_m(to_unit)) {
        let res = num * f / t;
        if !res.is_finite() {
            return None;
        }
        let txt = format!("{res:.4}").trim_end_matches('0').trim_end_matches('.').to_owned();
        return Some((format!("{txt} {to_unit}"), format!("长度换算：{left} → {txt} {to_unit}")));
    }
    // 存储（基准：字节 1024）
    let data_b = |u: &str| match u {
        "b" => Some(1.0),
        "kb" => Some(1024.0),
        "mb" => Some(1024.0 * 1024.0),
        "gb" => Some(1024.0 * 1024.0 * 1024.0),
        "tb" => Some(1024.0 * 1024.0 * 1024.0 * 1024.0),
        _ => None,
    };
    if let (Some(f), Some(t)) = (data_b(from_unit), data_b(to_unit)) {
        let res = num * f / t;
        if !res.is_finite() {
            return None;
        }
        let txt = format!("{res:.4}").trim_end_matches('0').trim_end_matches('.').to_owned();
        return Some((format!("{txt} {}", to_unit.to_ascii_uppercase()), format!("存储换算：{left} → {txt} {}", to_unit.to_ascii_uppercase())));
    }
    // 重量（基准：克）
    let wt_g = |u: &str| match u {
        "g" => Some(1.0),
        "kg" => Some(1000.0),
        "oz" => Some(28.349523125),
        "lb" => Some(453.59237),
        _ => None,
    };
    if let (Some(f), Some(t)) = (wt_g(from_unit), wt_g(to_unit)) {
        let res = num * f / t;
        if !res.is_finite() {
            return None;
        }
        let txt = format!("{res:.4}").trim_end_matches('0').trim_end_matches('.').to_owned();
        return Some((format!("{txt} {to_unit}"), format!("重量换算：{left} → {txt} {to_unit}")));
    }
    None
}

const MAX_EXPR_DEPTH: usize = 64;

/// 纯 Rust 科学表达式计算器（支持 + - * / ^ % 括号、pi/e 与 sqrt/sin/cos/tan/ln/log/abs/round/floor/ceil）。
pub fn eval_expr(input: &str) -> Option<f64> {
    let s = input.trim().strip_prefix('=').unwrap_or(input).trim();
    if s.is_empty() || s.len() > 512 {
        return None;
    }
    let has_op = s.bytes().any(|b| matches!(b, b'+' | b'-' | b'*' | b'/' | b'^' | b'%' | b'('));
    if !input.trim_start().starts_with('=') && !has_op {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0usize;
    let val = parse_add_sub(bytes, &mut pos, 0)?;
    skip_ws(bytes, &mut pos);
    if pos == bytes.len() && val.is_finite() {
        Some(val)
    } else {
        None
    }
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && b[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
}
fn parse_add_sub(b: &[u8], pos: &mut usize, depth: usize) -> Option<f64> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    let mut acc = parse_mul_div(b, pos, depth + 1)?;
    loop {
        skip_ws(b, pos);
        match b.get(*pos).copied() {
            Some(b'+') => {
                *pos += 1;
                acc += parse_mul_div(b, pos, depth + 1)?;
            }
            Some(b'-') => {
                *pos += 1;
                acc -= parse_mul_div(b, pos, depth + 1)?;
            }
            _ => return Some(acc),
        }
    }
}
fn parse_mul_div(b: &[u8], pos: &mut usize, depth: usize) -> Option<f64> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    let mut acc = parse_pow(b, pos, depth + 1)?;
    loop {
        skip_ws(b, pos);
        match b.get(*pos).copied() {
            Some(b'*') => {
                *pos += 1;
                acc *= parse_pow(b, pos, depth + 1)?;
            }
            Some(b'/') => {
                *pos += 1;
                let rhs = parse_pow(b, pos, depth + 1)?;
                if rhs == 0.0 {
                    return None;
                }
                acc /= rhs;
            }
            Some(b'%') => {
                *pos += 1;
                let rhs = parse_pow(b, pos, depth + 1)?;
                if rhs == 0.0 {
                    return None;
                }
                acc %= rhs;
            }
            _ => return Some(acc),
        }
    }
}
fn parse_pow(b: &[u8], pos: &mut usize, depth: usize) -> Option<f64> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    let base = parse_unary(b, pos, depth + 1)?;
    skip_ws(b, pos);
    if b.get(*pos) == Some(&b'^') {
        *pos += 1;
        let exp = parse_pow(b, pos, depth + 1)?;
        Some(base.powf(exp))
    } else {
        Some(base)
    }
}
fn parse_unary(b: &[u8], pos: &mut usize, depth: usize) -> Option<f64> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    skip_ws(b, pos);
    match b.get(*pos).copied() {
        Some(b'-') => {
            *pos += 1;
            Some(-parse_unary(b, pos, depth + 1)?)
        }
        Some(b'+') => {
            *pos += 1;
            parse_unary(b, pos, depth + 1)
        }
        _ => parse_primary(b, pos, depth + 1),
    }
}
fn parse_primary(b: &[u8], pos: &mut usize, depth: usize) -> Option<f64> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    skip_ws(b, pos);
    if b.get(*pos) == Some(&b'(') {
        *pos += 1;
        let v = parse_add_sub(b, pos, depth + 1)?;
        skip_ws(b, pos);
        if b.get(*pos) == Some(&b')') {
            *pos += 1;
            return Some(v);
        }
        return None;
    }
    // 数学函数与常量
    if b.get(*pos).is_some_and(u8::is_ascii_alphabetic) {
        let start = *pos;
        while *pos < b.len() && b[*pos].is_ascii_alphabetic() {
            *pos += 1;
        }
        let ident = std::str::from_utf8(&b[start..*pos]).ok()?;
        match ident {
            "pi" => return Some(std::f64::consts::PI),
            "e" => return Some(std::f64::consts::E),
            _ => {}
        }
        skip_ws(b, pos);
        if b.get(*pos) != Some(&b'(') {
            return None;
        }
        *pos += 1;
        let arg = parse_add_sub(b, pos, depth + 1)?;
        skip_ws(b, pos);
        if b.get(*pos) != Some(&b')') {
            return None;
        }
        *pos += 1;
        return match ident {
            "sqrt" => (arg >= 0.).then(|| arg.sqrt()),
            "sin" => Some(arg.sin()),
            "cos" => Some(arg.cos()),
            "tan" => Some(arg.tan()),
            "abs" => Some(arg.abs()),
            "ln" => (arg > 0.).then(|| arg.ln()),
            "log" => (arg > 0.).then(|| arg.log10()),
            "round" => Some(arg.round()),
            "floor" => Some(arg.floor()),
            "ceil" => Some(arg.ceil()),
            _ => None,
        };
    }
    let start = *pos;
    let mut dot = false;
    while *pos < b.len() {
        let ch = b[*pos];
        if ch.is_ascii_digit() {
            *pos += 1;
        } else if ch == b'.' && !dot {
            dot = true;
            *pos += 1;
        } else {
            break;
        }
    }
    if *pos == start {
        return None;
    }
    std::str::from_utf8(&b[start..*pos]).ok()?.parse().ok()
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let len = prefix.len();
    if s.len() >= len && s.is_char_boundary(len) && s[..len].eq_ignore_ascii_case(prefix) {
        Some(&s[len..])
    } else {
        None
    }
}

fn format_unix_ts(secs: i64) -> String {
    // 转换为本地可读日期时间，防溢出并校验合法 FILETIME 区间
    let Some(ticks) = secs
        .checked_add(11_644_473_600)
        .filter(|&v| v >= 0)
        .and_then(|v| v.checked_mul(10_000_000))
    else {
        return format!("{secs}");
    };
    let mut ft_local = FILETIME::default();
    let ft_utc = FILETIME {
        dwLowDateTime: (ticks as u64 & 0xFFFF_FFFF) as u32,
        dwHighDateTime: ((ticks as u64) >> 32) as u32,
    };
    let mut st = SYSTEMTIME::default();
    unsafe {
        if windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime(&ft_utc, &mut ft_local)
            .is_ok()
            && windows::Win32::System::Time::FileTimeToSystemTime(&ft_local, &mut st).is_ok()
        {
            return format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
            );
        }
    }
    format!("{secs}")
}

pub struct Spotlight {
    pub hwnd: HWND,
    pub visible: bool,
    pub query: String,
    cursor: usize,
    pub selected: usize,
    pub scroll: usize,
    pub hover: Option<usize>,
    pressed: Option<usize>,
    composing: bool,
    high_surrogate: Option<u16>,
    caret_created: bool,
    wake: isize,
    pub items: Vec<SpotItem>,
    pub canvas: Option<Canvas>,
    pub point: POINT,
    file_index: Arc<Mutex<Vec<(String, String)>>>,
    last_folders: Vec<String>,
    last_index_at: Option<Instant>,
    open_windows: Vec<(isize, String)>,
    frecency: HashMap<String, u32>,
    frecency_dirty: bool,
}

impl Spotlight {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            visible: false,
            query: String::new(),
            cursor: 0,
            selected: 0,
            scroll: 0,
            hover: None,
            pressed: None,
            composing: false,
            high_surrogate: None,
            caret_created: false,
            wake: 0,
            items: Vec::new(),
            canvas: None,
            point: POINT::default(),
            file_index: Arc::new(Mutex::new(Vec::new())),
            last_folders: Vec::new(),
            last_index_at: None,
            open_windows: Vec::new(),
            frecency: HashMap::new(),
            frecency_dirty: false,
        }
    }

    pub fn set_wake(&mut self, hwnd: HWND) {
        self.wake = hwnd.0 as isize;
    }

    pub fn take_index_dirty(&self) -> bool {
        INDEX_DIRTY.swap(false, Ordering::AcqRel)
    }

    pub fn flush_frecency_if_dirty(&mut self, dir: &Path) {
        if self.frecency_dirty {
            self.frecency_dirty = false;
            self.save_frecency(dir);
        }
    }

    pub fn load_frecency(&mut self, dir: &Path) {
        let path = dir.join("spotlight-frecency.json");
        let Ok(meta) = fs::metadata(&path) else {
            return;
        };
        if meta.len() > 256 * 1024 {
            return;
        }
        let Ok(bytes) = fs::read(&path) else {
            return;
        };
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        self.frecency.clear();
        for (k, v) in map.into_iter().take(256) {
            if let Some(n) = v.as_u64()
                && n > 0
            {
                self.frecency.insert(k, n.min(u32::MAX as u64) as u32);
            }
        }
    }

    pub fn save_frecency(&self, dir: &Path) {
        if self.frecency.is_empty() {
            return;
        }
        let mut entries: Vec<(&String, &u32)> = self.frecency.iter().collect();
        entries.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let mut map = serde_json::Map::new();
        for (k, &v) in entries.into_iter().take(256) {
            map.insert(k.clone(), Value::from(v));
        }
        let _ = crate::config::write(&dir.join("spotlight-frecency.json"), &Value::Object(map));
    }

    pub fn open(&mut self, s: &Value, folders: &[String], clip: &ClipboardHistory) {
        self.query.clear();
        self.cursor = 0;
        self.selected = 0;
        self.scroll = 0;
        self.hover = None;
        self.pressed = None;
        self.composing = false;
        self.high_surrogate = None;
        warm_start_apps_async(self.wake);
        self.schedule_file_index(folders);
        self.open_windows = enum_open_windows(self.hwnd);
        self.refresh_results(s, clip);
        let screen = os::reveal_screen(s);
        let dpi = os::dpi_for_rect(screen) * s.dec("Scale");
        let avail_w = (screen.right - screen.left - 24).max(320);
        let avail_h = (screen.bottom - screen.top - 48).max(280);
        let scale = dpi
            .min(avail_w as f32 / 640.)
            .min(avail_h as f32 / 448.)
            .max(0.5);
        let w = (640. * scale).round().min(avail_w as f32) as i32;
        let h = (448. * scale).round().min(avail_h as f32) as i32;
        let max_x = (screen.right - w - 8).max(screen.left + 8);
        let max_y = (screen.bottom - h - 12).max(screen.top + 12);
        self.point = POINT {
            x: (screen.left + (screen.right - screen.left - w) / 2)
                .clamp(screen.left + 8, max_x),
            y: (screen.top + ((screen.bottom - screen.top) as f32 * 0.22) as i32)
                .clamp(screen.top + 12, max_y),
        };
        if let Ok(c) = Canvas::new(w, h, scale) {
            self.canvas = Some(c);
            self.visible = true;
            self.draw(s);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(Some(self.hwnd));
            }
            self.anchor_ime();
        }
    }

    pub fn close(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.pressed = None;
        self.composing = false;
        self.high_surrogate = None;
        if self.caret_created {
            self.caret_created = false;
            unsafe {
                let _ = DestroyCaret();
            }
        }
        self.canvas = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn anchor_ime(&mut self) {
        let Some(c) = &self.canvas else { return };
        let prefix = &self.query[..self.cursor.min(self.query.len())];
        let x = ((60. + c.measure(prefix, 16.).min(c.w - 140.)) * c.dpi).round() as i32;
        let y = (28. * c.dpi).round() as i32;
        let h = (22. * c.dpi).round().max(12.) as i32;
        unsafe {
            if GetFocus() == self.hwnd {
                if !self.caret_created && CreateCaret(self.hwnd, None, 1, h).is_ok() {
                    self.caret_created = true;
                }
                let _ = SetCaretPos(x, y);
            }
            let himc = ImmGetContext(self.hwnd);
            if !himc.is_invalid() {
                let pt = POINT { x, y };
                let form = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: pt,
                    ..Default::default()
                };
                let _ = ImmSetCompositionWindow(himc, &form);
                let cand = CANDIDATEFORM {
                    dwIndex: 0,
                    dwStyle: CFS_EXCLUDE,
                    ptCurrentPos: pt,
                    rcArea: RECT {
                        left: x,
                        top: y,
                        right: x + 2,
                        bottom: y + h + 4,
                    },
                };
                let _ = ImmSetCandidateWindow(himc, &cand);
                let _ = ImmReleaseContext(self.hwnd, himc);
            }
        }
    }

    fn schedule_file_index(&mut self, folders: &[String]) {
        let stale = self.last_folders != folders
            || self
                .last_index_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        if !stale {
            return;
        }
        self.last_folders = folders.to_vec();
        self.last_index_at = Some(Instant::now());
        let list: Vec<String> = folders.iter().take(12).cloned().collect();
        let target = self.file_index.clone();
        let wake = self.wake;
        let _ = std::thread::Builder::new()
            .name("YukiDesk SpotIndex".into())
            .spawn(move || {
                let mut out = Vec::new();
                for folder in list {
                    let Ok(rd) = fs::read_dir(&folder) else {
                        continue;
                    };
                    for entry in rd.flatten().take(120) {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if name.starts_with('.') {
                            continue;
                        }
                        out.push((name, entry.path().to_string_lossy().into_owned()));
                        if out.len() >= 800 {
                            break;
                        }
                    }
                    if out.len() >= 800 {
                        break;
                    }
                }
                if let Ok(mut guard) = target.lock() {
                    *guard = out;
                }
                INDEX_DIRTY.store(true, Ordering::Release);
                if wake != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(wake as *mut _)),
                            crate::WM_WAKE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
    }

    fn push_item(
        &mut self,
        key: impl Into<String>,
        title: String,
        subtitle: String,
        glyph: &'static str,
        badge_color: Option<u32>,
        action: SpotAction,
    ) {
        self.items.push(SpotItem {
            key: key.into(),
            title,
            subtitle,
            glyph,
            badge_color,
            action,
        });
    }

    pub fn refresh_results(&mut self, s: &Value, clip: &ClipboardHistory) {
        self.items.clear();
        let q_owned = self.query.trim().to_owned();
        let q = q_owned.as_str();

        // 0. 多引擎网页快捷搜索前缀（g / gh / bd / b / zh，忽略大小写）
        for (prefix, engine, base_url) in [
            ("g ", "Google", "https://www.google.com/search?q="),
            ("gh ", "GitHub", "https://github.com/search?q="),
            ("bd ", "百度", "https://www.baidu.com/s?wd="),
            ("b ", "哔哩哔哩", "https://search.bilibili.com/all?keyword="),
            ("zh ", "知乎", "https://www.zhihu.com/search?type=content&q="),
        ] {
            if let Some(kw) = strip_prefix_ci(q, prefix)
                && !kw.trim().is_empty()
            {
                let kw = kw.trim();
                let url = format!("{base_url}{}", url_encode(kw));
                self.push_item(
                    format!("web:{prefix}"),
                    format!("在 {engine} 中搜索「{kw}」"),
                    url.clone(),
                    "\u{e774}",
                    None,
                    SpotAction::OpenUrl(url),
                );
                self.selected = 0;
                self.scroll = 0;
                return;
            }
        }

        // 0.5 开发者工具：UUID / Unix 时间戳 / 进制 / 单位换算
        if q.eq_ignore_ascii_case("uuid") {
            let id = generate_uuid_v4();
            self.push_item(
                "dev:uuid",
                id.clone(),
                "随机 UUID v4  ·  回车复制到剪贴板".into(),
                "\u{e943}",
                None,
                SpotAction::CopyText(id),
            );
        }
        if q.eq_ignore_ascii_case("ts") || strip_prefix_ci(q, "ts ").is_some() {
            let arg = strip_prefix_ci(q, "ts ").unwrap_or("").trim();
            if arg.is_empty() {
                let now_s = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64;
                self.push_item(
                    "dev:ts",
                    format!("{now_s}"),
                    format!("当前 Unix 时间戳 ({})  ·  回车复制", format_unix_ts(now_s)),
                    "\u{e823}",
                    None,
                    SpotAction::CopyText(now_s.to_string()),
                );
            } else if let Ok(v) = arg.parse::<i64>() {
                let secs = if v.abs() > 10_000_000_000 { v / 1000 } else { v };
                if (-62_135_596_800..=253_402_300_799).contains(&secs) {
                    let formatted = format_unix_ts(secs);
                    self.push_item(
                        "dev:ts_parse",
                        formatted.clone(),
                        format!("时间戳 {arg} → 本地时间  ·  回车复制"),
                        "\u{e823}",
                        None,
                        SpotAction::CopyText(formatted),
                    );
                }
            }
        }
        if let Some((val, desc)) = eval_radix(q) {
            self.push_item(
                "dev:radix",
                format!("= {val}"),
                desc,
                "\u{e8ef}",
                None,
                SpotAction::CopyText(val),
            );
        }
        if let Some((val, desc)) = eval_unit_convert(q) {
            self.push_item(
                "dev:unit",
                format!("= {val}"),
                desc,
                "\u{e8ef}",
                None,
                SpotAction::CopyText(val),
            );
        }

        // 1. 科学计算器
        if let Some(val) = eval_expr(q) {
            let val = if val == 0.0 { 0.0 } else { val };
            let formatted = if val != 0.0 && (val.abs() >= 1e15 || val.abs() < 1e-6) {
                format!("{val:.6e}")
            } else if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
                format!("{}", val.round() as i64)
            } else {
                format!("{val:.6}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            };
            self.push_item(
                "calc",
                format!("= {formatted}"),
                "科学计算结果  ·  回车复制到剪贴板".into(),
                "\u{e8ef}",
                None,
                SpotAction::CopyText(formatted),
            );
        }

        // 1.5 已打开窗口瞬时切换（`w ` 专项或按标题直搜，忽略大小写）
        let win_mode = q.eq_ignore_ascii_case("w") || strip_prefix_ci(q, "w ").is_some();
        let win_q = strip_prefix_ci(q, "w ")
            .unwrap_or(if q.eq_ignore_ascii_case("w") { "" } else { q })
            .trim();
        let wins = self.open_windows.clone();
        for (hwnd_raw, title) in wins {
            if win_mode || (!q.is_empty() && files::matches(&title, win_q)) {
                self.push_item(
                    format!("win:{title}"),
                    title,
                    "已打开窗口  ·  回车瞬时切换".into(),
                    "\u{e737}",
                    None,
                    SpotAction::FocusWindow(hwnd_raw),
                );
                if !win_mode && self.items.len() >= 6 {
                    break;
                }
            }
        }
        if win_mode {
            self.items.truncate(20);
            self.selected = self.selected.min(self.items.len().saturating_sub(1));
            self.ensure_visible();
            return;
        }

        // 2. 剪贴板专项搜索（cb / 剪贴板 前缀或匹配项）
        let clip_mode = q.eq_ignore_ascii_case("cb")
            || strip_prefix_ci(q, "cb ").is_some()
            || q.starts_with("剪贴板");
        let clip_q = strip_prefix_ci(q, "cb ")
            .or_else(|| q.strip_prefix("剪贴板"))
            .unwrap_or(if q.eq_ignore_ascii_case("cb") { "" } else { q })
            .trim();
        for entry in clip.items().into_iter().take(if clip_mode { 16 } else { 4 }) {
            if clip_mode || (!q.is_empty() && files::matches(&entry.text, clip_q)) {
                let badge = match entry.kind {
                    ClipKind::Color(rgb) => Some(rgb),
                    _ => None,
                };
                let kind_label = match entry.kind {
                    ClipKind::Link => "剪贴板链接",
                    ClipKind::Color(_) => "剪贴板色值",
                    ClipKind::Files => "剪贴板文件",
                    ClipKind::Image => "剪贴板图片",
                    ClipKind::Text => "剪贴板历史",
                };
                self.push_item(
                    format!("clip:{}", entry.id),
                    entry.preview.clone(),
                    format!(
                        "{}{}  ·  回车回写剪贴板",
                        if entry.pinned { "📌 " } else { "" },
                        kind_label
                    ),
                    "\u{e77f}",
                    badge,
                    SpotAction::CopyClip(entry.id),
                );
            }
        }
        if clip_mode {
            self.items.truncate(20);
            self.selected = self.selected.min(self.items.len().saturating_sub(1));
            self.ensure_visible();
            return;
        }

        let pinned_prefix = self.items.len();

        // 3. 常用项
        for link in s.items("DesktopLinks") {
            let title = link.str("Title");
            let target = link.str("Target");
            if !title.is_empty()
                && (q.is_empty() || files::matches(&format!("{title} {target}"), q))
            {
                self.push_item(
                    format!("fav:{target}"),
                    title.to_owned(),
                    format!("常用项  ·  {target}"),
                    "\u{e734}",
                    None,
                    SpotAction::OpenPath(target.to_owned()),
                );
            }
        }

        // 4. 系统与 YukiDesk 快捷动作
        let commands: [(&str, &str, &str, &str, SpotAction); 12] = [
            ("cmd:clip", "打开剪贴板历史面板", "可视化检索文本/图片/文件并一键自动粘贴", "\u{e77f}", SpotAction::ToggleClipboard),
            ("cmd:shelf", "打开 Drop Shelf 虚拟暂存架", "集中中转多目录文件并支持拖入/批量复制", "\u{e8de}", SpotAction::ToggleShelf),
            ("cmd:focus", "开始 / 暂停专注番茄钟", "一键切换时钟专注计时", "\u{e916}", SpotAction::ToggleFocus),
            ("cmd:theme", "切换深浅主题模式", "在浅色与深色模式间切换", "\u{e793}", SpotAction::ToggleTheme),
            ("cmd:p2", "打开外观与液态玻璃设置", "主题预设、顶栏形态与光学参数", "\u{e790}", SpotAction::SettingsPage(2)),
            ("cmd:p5", "打开顶栏布局设置", "调整模块分区与顺序", "\u{e8a9}", SpotAction::SettingsPage(5)),
            ("cmd:p3", "打开小文件夹设置", "管理桌面文件夹与收件箱", "\u{e838}", SpotAction::SettingsPage(3)),
            ("cmd:pre0", "应用「精简」顶栏预设", "只保留核心入口", "\u{e81c}", SpotAction::Preset(0)),
            ("cmd:pre3", "应用「监测」顶栏预设", "开启全套硬件监测胶囊", "\u{e9d9}", SpotAction::Preset(3)),
            ("cmd:lock", "锁定电脑", "Windows 系统锁屏", "\u{e72e}", SpotAction::Power(3)),
            ("cmd:sleep", "睡眠", "挂起至低功耗睡眠态", "\u{e708}", SpotAction::Power(2)),
            ("cmd:off", "关闭显示器", "立即熄屏节能", "\u{e7f4}", SpotAction::Power(4)),
        ];
        for (k, title, sub, glyph, act) in commands {
            if q.is_empty() || files::matches(&format!("{title} {sub}"), q) {
                self.push_item(k, title.into(), sub.into(), glyph, None, act);
            }
        }

        // 5. 小文件夹文件与开始菜单应用（输入关键词后检索）
        if !q.is_empty() {
            let mut matched_files = Vec::new();
            if let Ok(index) = self.file_index.lock() {
                for (name, path) in index.iter() {
                    if files::matches(name, q) {
                        matched_files.push((name.clone(), path.clone()));
                        if matched_files.len() >= 12 {
                            break;
                        }
                    }
                }
            }
            for (name, path) in matched_files {
                let parent = Path::new(&path)
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                self.push_item(
                    format!("file:{path}"),
                    name,
                    format!("小文件夹 · {parent}"),
                    "\u{e8a5}",
                    None,
                    SpotAction::OpenPath(path),
                );
            }
            for (name, path) in start_apps_cached(self.wake) {
                if files::matches(name, q) {
                    self.push_item(
                        format!("app:{path}"),
                        name.clone(),
                        "已安装应用".into(),
                        "\u{e71d}",
                        None,
                        SpotAction::OpenPath(path.clone()),
                    );
                    if self.items.len() >= 26 {
                        break;
                    }
                }
            }
        }

        // 按 Frecency 频次对常规结果稳定加权排序（计算器/窗口/工具保持最前）
        if pinned_prefix < self.items.len() {
            let freq = &self.frecency;
            self.items[pinned_prefix..].sort_by(|a, b| {
                let fa = freq.get(&a.key).copied().unwrap_or(0);
                let fb = freq.get(&b.key).copied().unwrap_or(0);
                fb.cmp(&fa)
            });
        }

        if !q.is_empty() {
            self.push_item(
                "web:bing",
                format!("在浏览器中搜索「{q}」"),
                "支持 g / gh / bd / b / zh 前缀切换搜索引擎".into(),
                "\u{e774}",
                None,
                SpotAction::WebSearch(q.to_owned()),
            );
        }

        self.items.truncate(20);
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        self.ensure_visible();
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + 7 {
            self.scroll = self.selected.saturating_sub(6);
        }
        self.scroll = self.scroll.min(self.items.len().saturating_sub(7));
    }

    pub fn draw(&mut self, s: &Value) {
        let Some(c) = self.canvas.as_mut() else {
            return;
        };
        let dark = os::dark(s.num("SettingsThemeMode"));
        let dyn_acc = match s.num("AccentSource") {
            1 => os::system_accent_color(),
            2 => crate::glass::wallpaper_dominant_color(),
            _ => None,
        };
        c.apply_theme_params(dark, s.num("ThemePreset"), dyn_acc, s.str("UiFontFamily"));
        let (w, h) = (c.w, c.h);
        c.start();
        c.draw_surface(8., 6., w - 16., h - 16., 18., 2.4, 0.96);

        // 顶部搜索输入栏 + 光标
        c.icon("\u{e721}", 26., 18., 28., 44., 18., c.accent);
        if self.query.is_empty() {
            c.text(
                "搜应用/文件/窗口(w ) · = 科学计算 · 换算(10km to mi) · cb 剪贴板",
                60.,
                18.,
                w - 130.,
                44.,
                14.,
                c.sub,
                false,
            );
        } else {
            c.text_w(&self.query, 60., 18., w - 130., 44., 16., c.fg, 500);
            let before = &self.query[..self.cursor.min(self.query.len())];
            let cx = (60. + c.measure(before, 16.)).min(w - 76.);
            c.fill(cx, 28., 1.8, 22., 0.9, c.accent);
        }
        c.center("ESC", w - 66., 27., 38., 24., 11., c.sub, false);
        c.tint(22., 66., w - 44., 1., 0., c.line, 0.8);

        // 候选结果列表（7 条可视窗口）
        for (slot, item) in self.items.iter().skip(self.scroll).take(7).enumerate() {
            let idx = self.scroll + slot;
            let y = 76. + slot as f32 * 48.;
            let active = idx == self.selected || self.hover == Some(idx);
            if active {
                c.fill(
                    18.,
                    y,
                    w - 36.,
                    44.,
                    11.,
                    if idx == self.selected {
                        mix(c.card, c.accent, 0.18)
                    } else {
                        c.card
                    },
                );
            }
            if let Some(rgb) = item.badge_color {
                c.fill(31., y + 11., 22., 22., 11., rgb);
                c.border(31., y + 11., 22., 22., 11., c.fg, 0.25, 1.);
            } else {
                c.icon(
                    item.glyph,
                    26.,
                    y,
                    32.,
                    44.,
                    16.,
                    if idx == self.selected { c.accent } else { c.fg },
                );
            }
            c.text_w(
                &item.title,
                64.,
                y + 3.,
                w - 140.,
                22.,
                14.,
                c.fg,
                if idx == self.selected { 600 } else { 500 },
            );
            c.text(&item.subtitle, 64., y + 23., w - 140., 18., 11.5, c.sub, false);
            if idx == self.selected {
                c.center("↵", w - 58., y, 30., 44., 14., c.accent, true);
            }
        }
        let foot = h - 34.;
        c.text(
            "w 切窗口 · cb 剪贴板 · ts/uuid/0xFF · g/gh/bd/b/zh 搜网页",
            26.,
            foot,
            w - 52.,
            20.,
            11.,
            c.sub,
            false,
        );
        let _ = c.end().and_then(|_| c.present(self.hwnd, self.point, 255));
    }

    fn execute_index(&mut self, idx: usize) -> Option<SpotAction> {
        let item = self.items.get(idx)?.clone();
        if !item.key.starts_with("win:") {
            let entry = self.frecency.entry(item.key).or_insert(0);
            *entry = entry.saturating_add(1);
            if self.frecency.len() > 512 {
                let mut sorted: Vec<(String, u32)> = self.frecency.drain().collect();
                sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                sorted.truncate(256);
                self.frecency = sorted.into_iter().collect();
            }
            self.frecency_dirty = true;
        }
        self.close();
        Some(item.action)
    }

    fn hit_index(&self) -> Option<usize> {
        let c = self.canvas.as_ref()?;
        let r = os::bounds(self.hwnd);
        let p = os::cursor();
        let x = (p.x - r.left) as f32 / c.dpi;
        let y = (p.y - r.top) as f32 / c.dpi;
        if x >= 18. && x <= c.w - 18. && y >= 76. && y < 76. + 7. * 48. {
            let i = self.scroll + ((y - 76.) / 48.) as usize;
            (i < self.items.len()).then_some(i)
        } else {
            None
        }
    }

    pub fn event(
        &mut self,
        msg: u32,
        w: WPARAM,
        s: &Value,
        clip: &ClipboardHistory,
    ) -> (bool, Option<SpotAction>) {
        if !self.visible {
            return (false, None);
        }
        match msg {
            WM_KILLFOCUS => {
                self.close();
                return (false, None);
            }
            WM_IME_STARTCOMPOSITION => {
                self.composing = true;
                self.anchor_ime();
                return (false, None);
            }
            WM_IME_ENDCOMPOSITION => {
                self.composing = false;
                return (false, None);
            }
            WM_IME_NOTIFY => return (false, None),
            WM_KEYDOWN => {
                if self.composing {
                    return (false, None);
                }
                let vk = VIRTUAL_KEY(w.0 as u16);
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
                match vk {
                    VK_ESCAPE => self.close(),
                    VK_UP => {
                        if !self.items.is_empty() {
                            self.selected =
                                (self.selected + self.items.len() - 1) % self.items.len();
                            self.ensure_visible();
                            self.draw(s);
                        }
                    }
                    VK_DOWN => {
                        if !self.items.is_empty() {
                            self.selected = (self.selected + 1) % self.items.len();
                            self.ensure_visible();
                            self.draw(s);
                        }
                    }
                    VK_LEFT => {
                        if self.cursor > 0 {
                            let prev = self.query[..self.cursor]
                                .char_indices()
                                .next_back()
                                .map_or(0, |(i, _)| i);
                            self.cursor = prev;
                            self.anchor_ime();
                            self.draw(s);
                        }
                    }
                    VK_RIGHT => {
                        if self.cursor < self.query.len() {
                            let next = self.query[self.cursor..]
                                .chars()
                                .next()
                                .map_or(self.query.len(), |ch| self.cursor + ch.len_utf8());
                            self.cursor = next;
                            self.anchor_ime();
                            self.draw(s);
                        }
                    }
                    VK_HOME => {
                        self.cursor = 0;
                        self.anchor_ime();
                        self.draw(s);
                    }
                    VK_END => {
                        self.cursor = self.query.len();
                        self.anchor_ime();
                        self.draw(s);
                    }
                    VK_BACK => {
                        if ctrl {
                            self.query.clear();
                            self.cursor = 0;
                        } else if self.cursor > 0 {
                            let prev = self.query[..self.cursor]
                                .char_indices()
                                .next_back()
                                .map_or(0, |(i, _)| i);
                            self.query.drain(prev..self.cursor);
                            self.cursor = prev;
                        }
                        self.refresh_results(s, clip);
                        self.anchor_ime();
                        self.draw(s);
                    }
                    VK_DELETE => {
                        if self.cursor < self.query.len() {
                            let next = self.query[self.cursor..]
                                .chars()
                                .next()
                                .map_or(self.query.len(), |ch| self.cursor + ch.len_utf8());
                            self.query.drain(self.cursor..next);
                            self.refresh_results(s, clip);
                            self.anchor_ime();
                            self.draw(s);
                        }
                    }
                    VK_V if ctrl => {
                        let pasted = crate::actions::paste(self.hwnd);
                        if !pasted.is_empty() && self.query.len() < 256 {
                            let remain = 256 - self.query.len();
                            let mut take = pasted.len().min(remain);
                            while take > 0 && !pasted.is_char_boundary(take) {
                                take -= 1;
                            }
                            if take > 0 {
                                let pos = self.cursor.min(self.query.len());
                                self.query.insert_str(pos, &pasted[..take]);
                                self.cursor = pos + take;
                                self.refresh_results(s, clip);
                                self.anchor_ime();
                                self.draw(s);
                            }
                        }
                    }
                    VK_RETURN => return (true, self.execute_index(self.selected)),
                    _ => return (false, None),
                }
                return (true, None);
            }
            WM_MOUSEWHEEL => {
                let delta = (w.0 >> 16) as i16;
                let max_scroll = self.items.len().saturating_sub(7);
                if delta < 0 {
                    self.scroll = (self.scroll + 1).min(max_scroll);
                } else {
                    self.scroll = self.scroll.saturating_sub(1);
                }
                self.draw(s);
                return (true, None);
            }
            WM_CHAR | WM_IME_CHAR => {
                let unit = w.0 as u16;
                if (0xd800..=0xdbff).contains(&unit) {
                    self.high_surrogate = Some(unit);
                    return (true, None);
                }
                let decoded = char::decode_utf16(
                    self.high_surrogate.take().into_iter().chain([unit]),
                )
                .next();
                if let Some(Ok(ch)) = decoded
                    && !ch.is_control()
                    && self.query.len() + ch.len_utf8() <= 256
                {
                    let pos = self.cursor.min(self.query.len());
                    self.query.insert(pos, ch);
                    self.cursor = pos + ch.len_utf8();
                    self.refresh_results(s, clip);
                    self.anchor_ime();
                    self.draw(s);
                }
                return (true, None);
            }
            WM_MOUSEMOVE => {
                let idx = self.hit_index();
                if idx != self.hover {
                    self.hover = idx;
                    if let Some(i) = idx {
                        self.selected = i;
                    }
                    self.draw(s);
                }
                return (true, None);
            }
            WM_LBUTTONDOWN => {
                self.pressed = self.hit_index();
                return (true, None);
            }
            WM_LBUTTONUP => {
                let hit = self.hit_index();
                if let Some(i) = hit
                    && self.pressed.take() == Some(i)
                {
                    return (true, self.execute_index(i));
                }
                self.pressed = None;
                return (true, None);
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                self.pressed = None;
                return (false, None);
            }
            _ => return (false, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_evaluates_precedence_and_parentheses() {
        assert!((eval_expr("= 2 + 3 * 4").unwrap() - 14.).abs() < 1e-9);
        assert!((eval_expr("(10 - 4) / 2 + 2^3").unwrap() - 11.).abs() < 1e-9);
        assert!((eval_expr("= sqrt(144) + sin(0)").unwrap() - 12.).abs() < 1e-9);
        assert!((eval_expr("= pi * 2").unwrap() - std::f64::consts::TAU).abs() < 1e-6);
        assert_eq!(eval_radix("0xFF").unwrap().0, "255");
        assert!(eval_unit_convert("100c to f").unwrap().0.starts_with("212"));
        assert!(eval_unit_convert("2gb to mb").unwrap().0.starts_with("2048"));
        assert!(eval_expr("hello").is_none());
    }

    #[test]
    fn spotlight_finds_commands_and_math_fast() {
        let mut spot = Spotlight::new(HWND::default());
        let s = crate::config::defaults(Path::new(r"C:\test"));
        let clip = ClipboardHistory::default();
        spot.query = "3*7+1".into();
        spot.refresh_results(&s, &clip);
        assert!(!spot.items.is_empty());
        assert_eq!(spot.items[0].title, "= 22");

        spot.query = "gh rust".into();
        spot.refresh_results(&s, &clip);
        assert!(spot.items[0].title.contains("GitHub"));
    }
}
