//! 由设置窗口提供统一的行与输入框。文件名、路径、预设名均作为数据处理，避免拼接命令。
use crate::{
    config::{self, Pref},
    files,
    os::{confirm, notice, open, select, supported},
    settings::Picker,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{Foundation::HWND, System::Com::*, UI::Shell::*},
    core::{HSTRING, Interface},
};

type Row = (String, String, String);
type Prompt = Option<(String, String)>;

fn same(a: &str, b: &str) -> bool {
    let trim = |path: &str| path.trim_end_matches(['\\', '/']).to_lowercase();
    trim(a) == trim(b)
}
fn leaf(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}
fn managed(s: &Value, path: &str) -> bool {
    Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .is_some_and(|p| same(p, s.str("StorageRoot")))
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', '/', ':', '?', '*', '|', '<', '>', '"'])
        && !name.ends_with(['.', ' '])
        && !name.chars().any(char::is_control)
        && name.encode_utf16().count() <= 255
        && Path::new(name).file_name().is_some()
}

pub fn rows(page: usize, s: &Value, folders: &[String]) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut row = |title: &str, detail: &str, id: &str| {
        rows.push((title.into(), detail.into(), format!("manage:{id}")))
    };
    match page {
        3 => {
            row("小文件夹存储目录", s.str("StorageRoot"), "root");
            row("新建小文件夹", "在存储目录中创建，自动出现在顶栏。", "new");
            row(
                "直连文件夹",
                "将已有目录挂到顶栏，文件保留在原处。",
                "connect",
            );
            let inbox = s.str("InboxFolder");
            row(
                "临时收件箱",
                if inbox.is_empty() {
                    "指定收件箱，按最近拖入或新增排序。"
                } else {
                    inbox
                },
                "inbox",
            );
            if !inbox.is_empty() {
                row(
                    "加入 Windows「发送到」",
                    "在资源管理器的右键菜单中添加收件箱入口。",
                    "sendto",
                );
            }
            for i in 0..3 {
                row(
                    &format!("小文件夹直达 · Ctrl + Alt + {}", i + 1),
                    s["FolderShortcuts"][i]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .unwrap_or("未分配"),
                    &format!("key:{i}"),
                );
            }
            for path in folders.iter().filter(|p| managed(s, p)) {
                row(
                    leaf(path),
                    "打开、调整顺序、重命名或删除。",
                    &format!("folder:{path}"),
                );
            }
            for path in s.items("LinkedFolders").iter().filter_map(Value::as_str) {
                row(
                    &format!("直连 · {}", leaf(path)),
                    path,
                    &format!("linked:{path}"),
                );
            }
        }
        4 => {
            row("添加常用项", "选择文件、快捷方式或文件夹。", "favorite");
            row("添加网址", "支持以 https:// 或 http:// 开头的网址。", "url");
            for link in s.items("DesktopLinks") {
                row(
                    &format!(
                        "{}{}",
                        if link.yes("OnBar") { "固定 · " } else { "" },
                        link.str("Title")
                    ),
                    link.str("Target"),
                    &format!("link:{}", link.str("Target")),
                );
            }
            row(
                "清空最近打开",
                &format!(
                    "已有 {} 条记录。清除记录会保留文件和常用项。",
                    s.items("RecentDesktopTargets").len()
                ),
                "clear",
            );
        }
        7 => {
            row(
                "保存当前布局",
                "保存模块位置、外观、唤出方式和玻璃取景。",
                "save",
            );
            row(
                "添加示例预设",
                "日常、游戏、录制。保留已有的同名预设。",
                "examples",
            );
            row(
                "按应用切换预设",
                "关联前台应用，离开时恢复原有顶栏。",
                "bind",
            );
            row(
                "导出布局和外观",
                "可选包含小文件夹偏好、直连路径和常用项。",
                "export",
            );
            row(
                "从备份导入",
                "从 YukiDesk 布局备份恢复设置并合并预设。",
                "import",
            );
            for p in s.items("DesktopPresets") {
                row(
                    &format!("预设 · {}", p.str("Name")),
                    "应用、重命名、复制、更新或删除。",
                    &format!("preset:{}", p.str("Name")),
                );
            }
            for r in s.items("AppScenes") {
                row(
                    r.str("Program"),
                    &format!("临时切换至「{}」", r.str("Preset")),
                    &format!("scene:{}", r.str("Program")),
                );
            }
        }
        _ => {}
    }
    rows
}

fn action_key(id: &str) -> Option<(&str, &str)> {
    let raw = id.strip_prefix("manage:")?;
    Some(raw.split_once(':').unwrap_or((raw, "")))
}

// 选择页打开后列表可能刷新。按原目标定位，避免操作到原下标的新条目。
fn find(s: &Value, list: &str, field: &str, key: &str) -> Option<usize> {
    s.items(list).iter().position(|v| v.str(field) == key)
}

fn order_options(p: &mut Picker, i: usize, count: usize) {
    p.add("up", "上移", "移到上一项之前", false);
    if i == 0 {
        p.disable();
    }
    p.add("down", "下移", "移到下一项之后", false);
    if i + 1 >= count {
        p.disable();
    }
}

pub fn picker(id: &str, s: &Value, folders: &[String]) -> Option<Picker> {
    let (action, key) = action_key(id)?;
    let mut p;
    match action {
        "root" => {
            p = Picker::new(id, "小文件夹存储目录");
            p.add("open", "在资源管理器中打开", s.str("StorageRoot"), false);
            p.add(
                "change",
                "更改存储目录",
                "显示新目录中的子文件夹，原有文件保留在原处",
                false,
            );
        }
        "folder" | "linked" => {
            p = Picker::new(id, leaf(key));
            p.add("open", "打开文件夹", key, false);
            if action == "folder" {
                let local = folders.iter().filter(|path| managed(s, path));
                let i = local.clone().position(|path| same(path, key))?;
                order_options(&mut p, i, local.count());
                p.add(
                    "rename",
                    "重命名",
                    "同时更新直达快捷键和常用项的路径",
                    false,
                );
            } else {
                p.add(
                    "relink",
                    "重新绑定",
                    "选择新的直连目录，原有文件保留在原处",
                    false,
                );
            }
            p.add(
                "inbox",
                "设为收件箱",
                "优先显示最近放入的文件",
                same(key, s.str("InboxFolder")),
            );
            if action == "folder" {
                p.add(
                    "delete",
                    "删除文件夹",
                    "将同时删除其中的文件，操作前会再次确认",
                    false,
                );
            } else {
                p.add(
                    "unlink",
                    "移除入口",
                    "移除直连和关联的快捷键，保留原始文件",
                    false,
                );
            }
            p.danger();
        }
        "inbox" | "key" => {
            let current = if action == "inbox" {
                p = Picker::new(id, "临时收件箱");
                s.str("InboxFolder")
            } else {
                let i = key.parse::<usize>().ok()?;
                let path = s.items("FolderShortcuts").get(i)?;
                p = Picker::new(id, &format!("小文件夹直达 · Ctrl + Alt + {}", i + 1));
                path.as_str().unwrap_or_default()
            };
            for path in folders {
                p.add(
                    path.as_str(),
                    leaf(path),
                    path.as_str(),
                    same(path, current),
                );
            }
            if action == "inbox" {
                p.add(
                    "browse",
                    "选择其他文件夹",
                    "将新目录添加到直连文件夹",
                    false,
                );
                p.add(
                    "",
                    "不使用收件箱",
                    "保留文件夹及其中的文件",
                    current.is_empty(),
                );
            } else {
                p.add("", "不分配", "解除这组快捷键的绑定", current.is_empty());
            }
        }
        "favorite" => {
            p = Picker::new(id, "添加常用项");
            p.add(
                "file",
                "文件或快捷方式",
                "从本机选择文件、程序或快捷方式",
                false,
            );
            p.add("folder", "文件夹", "在常用项中添加目录入口", false);
        }
        "link" => {
            let i = find(s, "DesktopLinks", "Target", key)?;
            let item = &s.items("DesktopLinks")[i];
            p = Picker::new(id, item.str("Title"));
            p.add("open", "打开", key, false);
            if !supported(key) {
                p.disable();
            }
            if item.yes("OnBar") {
                p.add("unpin", "取消固定到顶栏", "保留在常用项列表中", false);
            } else {
                p.add("pin", "固定到顶栏", "在顶栏单独显示此入口", false);
            }
            p.add("rename", "重命名", "仅更改显示名称", false);
            order_options(&mut p, i, s.items("DesktopLinks").len());
            p.add("remove", "移除常用项", "移除入口，保留原始文件", false);
            p.danger();
        }
        "preset" => {
            find(s, "DesktopPresets", "Name", key)?;
            p = Picker::new(id, &format!("预设 · {key}"));
            p.add("apply", "应用预设", "切换到保存的布局和外观", false);
            p.add("rename", "重命名", "同时更新应用关联", false);
            p.add("duplicate", "复制预设", "创建可单独调整的副本", false);
            p.add(
                "overwrite",
                "用当前布局覆盖",
                "将当前布局和外观写入此预设",
                false,
            );
            p.danger();
            p.add("delete", "删除预设", "同时移除与此预设的应用关联", false);
            p.danger();
        }
        "bind" | "scene" => {
            let current = if action == "scene" {
                let i = find(s, "AppScenes", "Program", key)?;
                p = Picker::new(id, key);
                s.items("AppScenes")[i].str("Preset")
            } else {
                p = Picker::new(id, "按应用切换预设");
                ""
            };
            for preset in s.items("DesktopPresets") {
                let name = preset.str("Name");
                if !name.is_empty() {
                    let detail = if action == "scene" {
                        "应用位于前台时启用"
                    } else {
                        "选择使用此预设的应用程序"
                    };
                    p.add(name, name, detail, current == name);
                }
            }
            if action == "scene" {
                p.add("", "移除关联", "保留预设，停止自动切换", false);
                p.danger();
            } else if p.items.is_empty() {
                return None;
            }
        }
        "export" => {
            p = Picker::new(id, "导出布局和外观");
            p.add(
                "layout",
                "仅布局、预设及外观",
                "不包含小文件夹路径和常用项",
                false,
            );
            p.add(
                "full",
                "同时包含目录路径和常用项",
                "包括文件夹偏好和快捷键，不复制文件内容",
                false,
            );
        }
        _ => return None,
    }
    Some(p)
}
fn selected_path(hwnd: HWND, folder: bool) -> Option<String> {
    select(hwnd, folder, false)?
        .into_os_string()
        .into_string()
        .ok()
}
fn connected(s: &Value, path: &str) -> bool {
    s.items("LinkedFolders")
        .iter()
        .filter_map(Value::as_str)
        .any(|p| same(p, path))
}
fn connect(s: &mut Value, path: &str) {
    if !connected(s, path)
        && let Some(links) = s["LinkedFolders"].as_array_mut()
    {
        links.push(path.into());
    }
}
pub(super) fn inbox(s: &mut Value, path: &str) {
    s["InboxFolder"] = path.into();
    if !path.is_empty() {
        if !s["FolderViews"][path].is_object() {
            s["FolderViews"][path] = json!({});
        }
        s["FolderViews"][path]["Sort"] = "arrived".into();
    }
}

/// 大小写不敏感、规范化斜杠并严格按路径段边界判断 `path` 是否等于或在 `old` 之下。
fn split_prefix_ci<'a>(path: &'a str, old: &str) -> Option<&'a str> {
    let old_clean = old.trim_end_matches(['\\', '/']);
    let path_clean = path.trim_end_matches(['\\', '/']);
    if old_clean.is_empty() {
        return None;
    }
    let old_norm: String = old_clean
        .chars()
        .map(|c| if c == '/' { '\\' } else { c })
        .collect::<String>()
        .to_lowercase();
    let path_norm: String = path_clean
        .chars()
        .map(|c| if c == '/' { '\\' } else { c })
        .collect::<String>()
        .to_lowercase();
    if path_norm == old_norm {
        return Some("");
    }
    // 严格校验目录分隔边界（避免 C:\a 误匹配 C:\ab），并用原始路径前缀字符数做安全切片
    let prefix_with_sep = format!("{old_norm}\\");
    if !path_norm.starts_with(&prefix_with_sep) {
        return None;
    }
    let skip_chars = old_clean.chars().count();
    let mut iter = path_clean.char_indices();
    let byte_after_old = iter.nth(skip_chars).map_or(path_clean.len(), |(i, _)| i);
    let tail = path_clean[byte_after_old..].trim_start_matches(['\\', '/']);
    Some(tail)
}

/// 重新绑定目录时保留子目录的视图和常用项。移除入口仅取消收件箱、直达键并清理关联旧视图。
fn remap(s: &mut Value, old: &str, new: Option<&str>) {
    let replace = |v: &mut Value| {
        let Some(path) = v.as_str() else { return };
        if let Some(rest) = split_prefix_ci(path, old) {
            if rest.is_empty() {
                *v = new.map_or(Value::Null, Value::from);
            } else if let Some(base) = new {
                let norm_rest = rest.replace('/', "\\");
                *v = json!(Path::new(base).join(norm_rest));
            }
        }
    };
    if let Some(paths) = s["FolderShortcuts"].as_array_mut() {
        for path in paths {
            replace(path)
        }
    }
    replace(&mut s["InboxFolder"]);
    if s["InboxFolder"].is_null() {
        s["InboxFolder"] = "".into();
    }
    if let Some(links) = s["LinkedFolders"].as_array_mut() {
        for link in links.iter_mut() {
            if link.as_str().is_some_and(|p| same(p, old)) {
                replace(link);
            }
        }
        links.retain(|link| !link.is_null());
    }
    if let Some(base) = new {
        if let Some(links) = s["DesktopLinks"].as_array_mut() {
            for link in links.iter_mut().filter(|v| v.is_object()) {
                replace(&mut link["Target"]);
            }
        }
        if let Some(views) = s["FolderViews"].as_object_mut() {
            for (path, view) in std::mem::take(views) {
                let target_key = if let Some(rest) = split_prefix_ci(&path, old) {
                    if rest.is_empty() {
                        base.to_owned()
                    } else {
                        let norm_rest = rest.replace('/', "\\");
                        Path::new(base)
                            .join(norm_rest)
                            .to_string_lossy()
                            .into_owned()
                    }
                } else {
                    path
                };
                views.insert(target_key, view);
            }
        }
    } else if let Some(views) = s["FolderViews"].as_object_mut() {
        views.retain(|path, _| split_prefix_ci(path, old).is_none());
    }
}

fn send_to(target: &str) -> windows::core::Result<bool> {
    const LABEL: &str = "YukiDesk · SendTo inbox";
    unsafe {
        let dir = SHGetKnownFolderPath(&FOLDERID_SendTo, KF_FLAG_DEFAULT, None)?;
        let path =
            PathBuf::from(std::ffi::OsString::from_wide(dir.as_wide())).join("YukiDesk 收件箱.lnk");
        CoTaskMemFree(Some(dir.0.cast()));
        let file = HSTRING::from(path.as_path());
        if path.exists() {
            if path.is_symlink() {
                return Ok(false);
            }
            let old: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            old.cast::<IPersistFile>()?.Load(&file, STGM_READ)?;
            let mut buffer = [0u16; 256];
            old.GetDescription(&mut buffer)?;
            if String::from_utf16_lossy(&buffer).trim_end_matches('\0') != LABEL {
                return Ok(false);
            }
        }
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target))?;
        link.SetDescription(&HSTRING::from(LABEL))?;
        link.cast::<IPersistFile>()?.Save(&file, true)?;
    }
    Ok(true)
}

fn folder(
    hwnd: HWND,
    path: &str,
    s: &mut Value,
    folders: &[String],
    text: Option<&str>,
    choice: Option<&str>,
) -> Prompt {
    let mut order: Vec<_> = folders
        .iter()
        .filter(|p| managed(s, p))
        .map(|p| leaf(p).to_string())
        .collect();
    let name = leaf(path);
    if !managed(s, path) {
        return None;
    }
    let i = order.iter().position(|n| n == name)?;
    if let Some(next) = text {
        if next == name {
            return None;
        }
        if !valid_name(next) {
            notice(hwnd, "请输入有效的 Windows 文件夹名称。");
            return None;
        }
        let dest = Path::new(path).with_file_name(next);
        if dest.exists() && !same(next, name) {
            notice(hwnd, "已有同名文件夹。");
            return None;
        }
        if let Err(e) = files::configured_folder(hwnd, path, Some(next)) {
            notice(hwnd, &e.message());
            return None;
        }
        remap(s, path, dest.to_str());
        order[i] = next.to_owned();
    } else {
        match choice? {
            "open" => open(path),
            "up" if i > 0 => order.swap(i, i - 1),
            "down" if i + 1 < order.len() => order.swap(i, i + 1),
            "rename" => return Some(("重命名小文件夹".into(), name.into())),
            "inbox" => inbox(s, path),
            "delete" if confirm(hwnd, &format!("要删除「{name}」及其中的文件吗？\n{path}")) => {
                if let Err(e) = files::configured_folder(hwnd, path, None) {
                    notice(hwnd, &e.message());
                } else if !Path::new(path).exists() {
                    order.remove(i);
                    remap(s, path, None);
                }
            }
            _ => return None,
        }
    }
    s["Folders"] = json!(order);
    None
}

fn preset_exists(s: &Value, name: &str) -> bool {
    s.items("DesktopPresets")
        .iter()
        .any(|p| p.str("Name").to_lowercase() == name.to_lowercase())
}
fn save(s: &mut Value, name: &str, profile: Value) {
    if !preset_exists(s, name)
        && let Some(profiles) = s["DesktopPresets"].as_array_mut()
    {
        profiles.push(json!({"Name":name,"Values":profile}));
    }
}

fn preset(hwnd: HWND, i: usize, s: &mut Value, text: Option<&str>, choice: Option<&str>) -> Prompt {
    let item = s.items("DesktopPresets").get(i)?;
    let name = item.str("Name").to_owned();
    let values = item["Values"].clone();
    if let Some(next) = text {
        if next == name {
            return None;
        }
        if !next.eq_ignore_ascii_case(&name) && preset_exists(s, next) {
            notice(hwnd, "已有同名预设。");
            return None;
        }
        if !item.is_object() {
            return None;
        }
        s["DesktopPresets"][i]["Name"] = next.into();
        for rule in s["AppScenes"].as_array_mut().into_iter().flatten() {
            if rule.str("Preset") == name {
                rule["Preset"] = next.into();
            }
        }
        return None;
    }
    match choice? {
        "apply" => config::apply(s, &values),
        "rename" => return Some(("重命名预设".into(), name)),
        "duplicate" => {
            let mut next = format!("{name} 副本");
            let mut n = 2;
            while preset_exists(s, &next) {
                next = format!("{name} 副本 {n}");
                n += 1;
            }
            save(s, &next, values);
        }
        "overwrite"
            if item.is_object() && confirm(hwnd, &format!("用当前布局覆盖「{name}」吗？")) =>
        {
            s["DesktopPresets"][i]["Values"] = config::profile(s);
        }
        "delete" if confirm(hwnd, &format!("删除预设「{name}」及其应用关联吗？")) => {
            s["DesktopPresets"].as_array_mut()?.remove(i);
            s["AppScenes"]
                .as_array_mut()?
                .retain(|r| r.str("Preset") != name);
        }
        _ => {}
    }
    None
}

fn import(hwnd: HWND, s: &mut Value) -> Option<()> {
    let file = select(hwnd, false, false)?;
    let Ok(v) = config::read(&file) else {
        notice(hwnd, "无法读取备份，请选择有效的 JSON 文件。");
        return None;
    };
    let mut next = s.clone();
    if !config::import(&mut next, &v) || v["Settings"].as_object().is_none_or(|m| m.is_empty()) {
        notice(hwnd, "不支持的布局备份。");
        return None;
    }
    let extra = if v["Folders"].is_object() {
        "\n此备份还包含目录路径、快捷键和常用项。"
    } else {
        ""
    };
    if confirm(
        hwnd,
        &format!("从所选备份恢复布局与外观？同名预设会被覆盖。{extra}"),
    ) {
        for previous in s.items("DesktopPresets") {
            if !preset_exists(&next, previous.str("Name")) {
                next["DesktopPresets"]
                    .as_array_mut()?
                    .push(previous.clone());
            }
        }
        *s = next;
    }
    Some(())
}

pub fn run(
    hwnd: HWND,
    id: &str,
    s: &mut Value,
    folders: &[String],
    text: Option<&str>,
    choice: Option<&str>,
) -> Prompt {
    let (action, key) = action_key(id)?;
    let text = text.map(str::trim);
    if text == Some("") {
        return None;
    }
    match action {
        "root" => match choice? {
            "open" => open(s.str("StorageRoot")),
            "change" => {
                let dir = selected_path(hwnd, true)?;
                if fs::read_dir(&dir).is_err() {
                    notice(hwnd, "目录暂时无法读取。");
                    return None;
                }
                if confirm(
                    hwnd,
                    &format!("改为显示下列目录的子文件夹吗？原有文件会留在原处。\n{dir}"),
                ) {
                    s["StorageRoot"] = dir.into();
                    s["Folders"] = json!([]);
                }
            }
            _ => {}
        },
        "new" => {
            let Some(name) = text else {
                return Some(("新建小文件夹".into(), "".into()));
            };
            if !valid_name(name) {
                notice(hwnd, "请输入有效的 Windows 文件夹名称。");
                return None;
            }
            let path = Path::new(s.str("StorageRoot")).join(name);
            if let Err(err) = fs::create_dir_all(&path) {
                notice(hwnd, &format!("无法新建小文件夹\n{err}"))
            } else {
                if let Some(list) = s["Folders"].as_array_mut()
                    && !list
                        .iter()
                        .any(|v| v.as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
                {
                    list.push(name.into());
                }
                s["ShowFolders"] = true.into();
            }
        }
        "folder" => return folder(hwnd, key, s, folders, text, choice),
        "connect" => {
            let path = selected_path(hwnd, true)?;
            if folders.iter().any(|current| same(current, &path)) {
                notice(hwnd, "顶栏已包含该文件夹。");
                return None;
            }
            connect(s, &path);
            s["ShowFolders"] = true.into();
        }
        "linked" if connected(s, key) => match choice? {
            "open" => open(key),
            "relink" => {
                let path = selected_path(hwnd, true)?;
                if folders.iter().any(|p| same(p, &path)) {
                    notice(hwnd, "顶栏已包含该文件夹。");
                    return None;
                }
                remap(s, key, Some(&path));
            }
            "inbox" => inbox(s, key),
            "unlink" => remap(s, key, None),
            _ => {}
        },
        "inbox" => {
            let target = choice?;
            if target == "browse" {
                let path = selected_path(hwnd, true)?;
                if !folders.iter().any(|v| same(v, &path)) {
                    connect(s, &path);
                }
                inbox(s, &path);
            } else if target.is_empty() || folders.iter().any(|path| path == target) {
                inbox(s, target);
            }
        }
        "sendto" => {
            let path = s.str("InboxFolder");
            if !Path::new(path).is_dir() {
                notice(hwnd, "请先选择可用的收件箱。");
                return None;
            }
            match send_to(path) {
                Ok(true) => notice(hwnd, "已加入 Windows「发送到」。"),
                Ok(false) => notice(hwnd, "「发送到」中已有同名快捷方式，已保留原文件。"),
                Err(e) => notice(hwnd, &e.message()),
            }
        }
        "key" => {
            let i = key.parse::<usize>().ok()?;
            let path = choice?;
            if i >= 3 || (!path.is_empty() && !folders.iter().any(|v| v == path)) {
                return None;
            }
            if !path.is_empty()
                && s.yes("RevealWithHotkey")
                && s.num("RevealHotkeyModifiers") == 3
                && s.num("RevealHotkeyKey") == 35 + i as i32
            {
                notice(hwnd, "这组快捷键已用于唤出顶栏。");
                return None;
            }
            s["FolderShortcuts"][i] = if path.is_empty() {
                Value::Null
            } else {
                path.into()
            };
        }
        "favorite" | "url" => {
            let target = if action == "url" {
                let Some(url) = text else {
                    return Some(("网址".into(), "https://".into()));
                };
                let Some(host) = url
                    .strip_prefix("https://")
                    .or_else(|| url.strip_prefix("http://"))
                else {
                    notice(hwnd, "请填写 http:// 或 https:// 网址。");
                    return None;
                };
                if host.is_empty()
                    || host.starts_with(['/', ':', '?', '#'])
                    || url.contains(char::is_whitespace)
                {
                    notice(hwnd, "请输入完整的网址。");
                    return None;
                }
                url.to_string()
            } else {
                selected_path(
                    hwnd,
                    match choice? {
                        "file" => false,
                        "folder" => true,
                        _ => return None,
                    },
                )?
            };
            if s.items("DesktopLinks").iter().any(|link| {
                if action == "url" {
                    link.str("Target") == target
                } else {
                    same(link.str("Target"), &target)
                }
            }) {
                notice(hwnd, "此项目已加入常用项。");
                return None;
            }
            let title = if action == "url" {
                target.split('/').nth(2)?
            } else {
                leaf(&target)
            };
            s["DesktopLinks"]
                .as_array_mut()?
                .push(json!({"Title":title,"Target":target,"OnBar":false}));
            s["ShowFavorites"] = true.into();
        }
        "link" => {
            let i = find(s, "DesktopLinks", "Target", key)?;
            let item = s.items("DesktopLinks").get(i)?;
            if !item.is_object() {
                return None;
            }
            if let Some(name) = text {
                s["DesktopLinks"][i]["Title"] = name.into();
                return None;
            }
            match choice? {
                "open" if supported(item.str("Target")) => open(item.str("Target")),
                "pin" => s["DesktopLinks"][i]["OnBar"] = true.into(),
                "unpin" => s["DesktopLinks"][i]["OnBar"] = false.into(),
                "rename" => return Some(("常用项名称".into(), item.str("Title").into())),
                "up" if i > 0 => s["DesktopLinks"].as_array_mut()?.swap(i, i - 1),
                "down" if i + 1 < s.items("DesktopLinks").len() => {
                    s["DesktopLinks"].as_array_mut()?.swap(i, i + 1)
                }
                "remove" => {
                    s["DesktopLinks"].as_array_mut()?.remove(i);
                }
                _ => {}
            }
        }
        "clear" if confirm(hwnd, "清空最近打开记录？文件和常用项会保留。") => {
            s["RecentDesktopTargets"] = json!([])
        }
        "save" => {
            let Some(name) = text else {
                return Some(("保存当前布局".into(), "".into()));
            };
            if preset_exists(s, name) {
                notice(hwnd, "已有同名预设。");
                return None;
            }
            save(s, name, config::profile(s));
        }
        "preset" => {
            return preset(
                hwnd,
                find(s, "DesktopPresets", "Name", key)?,
                s,
                text,
                choice,
            );
        }
        "examples" => {
            for name in ["日常", "游戏", "录制"] {
                let mut values = config::profile(s);
                if name == "游戏" {
                    for k in ["ShowMusic", "ShowSpectrum", "RevealOnTopEdge"] {
                        values[k] = false.into();
                    }
                    values["RevealWithHotkey"] = true.into();
                    values["FreezePanelGlass"] = true.into();
                }
                if name == "录制" {
                    values["ShowSpectrum"] = false.into();
                    values["FreezePanelGlass"] = true.into();
                    values["ShowInScreenCapture"] = true.into();
                    values["WallpaperOnlyCapture"] = false.into();
                }
                save(s, name, values);
            }
        }
        "bind" | "scene" => {
            if action == "bind" && choice.is_none() {
                notice(hwnd, "请先保存一个预设，或添加示例预设。");
                return None;
            }
            let choice = choice?;
            if choice.is_empty() {
                if action != "scene" {
                    return None;
                }
            } else {
                find(s, "DesktopPresets", "Name", choice)?;
            }
            let program = if action == "bind" {
                let exe = select(hwnd, false, false)?;
                let name = exe.file_name()?.to_str()?;
                if !name.to_lowercase().ends_with(".exe") {
                    notice(hwnd, "请选取 Windows 应用程序（.exe）。");
                    return None;
                }
                name.to_owned()
            } else {
                find(s, "AppScenes", "Program", key)?;
                key.to_owned()
            };
            let rules = s["AppScenes"].as_array_mut()?;
            rules.retain(|rule| !rule.str("Program").eq_ignore_ascii_case(&program));
            if !choice.is_empty() {
                rules.push(json!({"Program":program,"Preset":choice}));
            }
        }
        "export" => {
            let include = match choice? {
                "layout" => false,
                "full" => true,
                _ => return None,
            };
            let file = select(hwnd, false, true)?;
            if let Err(err) = config::write(&file, &config::export(s, include)) {
                notice(hwnd, &format!("备份未保存\n{err}"))
            }
        }
        "import" => {
            import(hwnd, s);
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> Value {
        config::defaults(Path::new(r"C:\example"))
    }
    #[test]
    fn folder_picker_preserves_paths_when_the_list_refreshes() {
        let mut s = profile();
        let mut folders = vec![r"C:\example\资料".to_owned(), r"D:\直连\资料".to_owned()];
        let id = "manage:key:0";
        let page = picker(id, &s, &folders).unwrap();
        let selected = &page.items[1].value;
        folders.swap(0, 1);
        run(HWND::default(), id, &mut s, &folders, None, Some(selected));
        assert_eq!(s["FolderShortcuts"][0], r"D:\直连\资料");
        folders.remove(0);
        run(
            HWND::default(),
            "manage:inbox",
            &mut s,
            &folders,
            None,
            Some(selected),
        );
        assert!(s.str("InboxFolder").is_empty());
        run(HWND::default(), id, &mut s, &folders, None, Some(""));
        assert!(s["FolderShortcuts"][0].is_null());
    }
    #[test]
    fn favorite_picker_tracks_the_original_target_including_colons() {
        let mut s = profile();
        s["DesktopLinks"] = json!([
            {"Title":"示例","Target":"https://example.org:8443/"},
            {"Title":"目录","Target":r"D:\example"}
        ]);
        let id = "manage:link:https://example.org:8443/";
        assert!(picker(id, &s, &[]).is_some());
        run(HWND::default(), id, &mut s, &[], None, Some("down"));
        run(HWND::default(), id, &mut s, &[], None, Some("pin"));
        assert!(!s["DesktopLinks"][0].yes("OnBar"));
        assert!(s["DesktopLinks"][1].yes("OnBar"));
        run(HWND::default(), id, &mut s, &[], None, Some("remove"));
        assert!(picker(id, &s, &[]).is_none());
        assert_eq!(s["DesktopLinks"][0]["Title"], "目录");
    }
    #[test]
    fn relink_keeps_children_and_clears_shortcuts_on_unlink() {
        let mut s = profile();
        s["LinkedFolders"] = json!([r"C:\a", r"C:\ab"]);
        s["FolderShortcuts"] = json!([r"C:\a", null, null]);
        s["InboxFolder"] = json!(r"C:\a");
        s["DesktopLinks"] = json!([{"Target":r"C:\a\1.txt"},{"Target":"https://example.org"}]);
        s["FolderViews"] = json!({r"C:\a\sub":{"ListView":true}});
        remap(&mut s, r"C:\a", Some(r"D:\新"));
        assert_eq!(s["DesktopLinks"][0]["Target"], r"D:\新\1.txt");
        assert_eq!(s["DesktopLinks"][1]["Target"], "https://example.org");
        assert_eq!(s["LinkedFolders"][1], r"C:\ab");
        assert_eq!(s["FolderShortcuts"][0], r"D:\新");
        assert!(s["FolderViews"][r"D:\新\sub"].yes("ListView"));
        remap(&mut s, r"D:\新", None);
        assert_eq!(s.items("LinkedFolders").len(), 1);
        assert!(s.str("InboxFolder").is_empty());
        assert!(s["FolderShortcuts"][0].is_null());
        assert!(s["FolderViews"].as_object().unwrap().is_empty());
    }
    #[test]
    fn remap_is_case_insensitive_and_respects_segment_boundary() {
        let mut s = profile();
        s["DesktopLinks"] = json!([
            {"Target": r"c:/Users/Demo/sub/note.txt"},
            {"Target": r"C:\Users\Demo2\keep.txt"}
        ]);
        s["FolderViews"] = json!({
            r"c:\users\demo\sub": {"ListView": true},
            r"C:\Users\Demo2": {"ListView": false}
        });
        remap(&mut s, r"C:\Users\Demo", Some(r"D:\Archive"));
        assert_eq!(s["DesktopLinks"][0]["Target"], r"D:\Archive\sub\note.txt");
        assert_eq!(s["DesktopLinks"][1]["Target"], r"C:\Users\Demo2\keep.txt");
        assert!(s["FolderViews"][r"D:\Archive\sub"].yes("ListView"));
        assert!(s["FolderViews"].get(r"C:\Users\Demo2").is_some());
        remap(&mut s, r"d:\archive", None);
        assert!(s["FolderViews"].get(r"D:\Archive\sub").is_none());
        assert!(s["FolderViews"].get(r"C:\Users\Demo2").is_some());
    }
    #[test]
    fn examples_are_idempotent_and_rename_updates_rules() {
        let mut s = profile();
        for _ in 0..2 {
            run(HWND::default(), "manage:examples", &mut s, &[], None, None);
        }
        assert_eq!(s.items("DesktopPresets").len(), 3);
        s["AppScenes"] = json!([{"Program":"game.exe","Preset":"游戏"}]);
        run(
            HWND::default(),
            "manage:preset:游戏",
            &mut s,
            &[],
            Some("专注"),
            None,
        );
        assert_eq!(s["AppScenes"][0]["Preset"], "专注");
        assert!(!s["DesktopPresets"][1]["Values"].yes("ShowMusic"));
        let id = "manage:scene:game.exe";
        let page = picker(id, &s, &[]).unwrap();
        assert_eq!(page.items[1].value, "专注");
        run(HWND::default(), id, &mut s, &[], None, Some("游戏"));
        assert_eq!(s["AppScenes"][0]["Preset"], "专注");
        run(HWND::default(), id, &mut s, &[], None, Some("录制"));
        assert_eq!(s["AppScenes"][0]["Preset"], "录制");
        run(HWND::default(), id, &mut s, &[], None, Some(""));
        assert!(s.items("AppScenes").is_empty());
    }
    #[test]
    fn cannot_escape_storage_root() {
        assert!(valid_name("设计稿 2026"));
        for bad in [
            "..", ".", "a:b", r"..\foo", "a/b", r"\server", "a.", "foo\0",
        ] {
            assert!(!valid_name(bad))
        }
    }
}
