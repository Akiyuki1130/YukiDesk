use super::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{POINT, POINTL},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL},
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::*,
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{BHID_SFUIObject, DragQueryFileW, HDROP, IShellItem, SHCreateItemFromParsingName},
    },
    core::{HSTRING, Ref, Result, implement},
};

fn has_hdrop(data: &IDataObject) -> bool {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe { data.QueryGetData(&fmt).is_ok() }
}

fn dropped_paths(data: &IDataObject) -> Vec<String> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut out = Vec::new();
    unsafe {
        if let Ok(mut medium) = data.GetData(&fmt) {
            if medium.tymed == TYMED_HGLOBAL.0 as u32 {
                let hdrop = HDROP(medium.u.hGlobal.0);
                if !hdrop.0.is_null() {
                    let count = DragQueryFileW(hdrop, u32::MAX, None).min(256);
                    for i in 0..count {
                        let needed = DragQueryFileW(hdrop, i, None) as usize;
                        if needed > 0 && needed < 32768 {
                            let mut buf = vec![0u16; needed + 1];
                            let n = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                            if n > 0 && n <= needed {
                                out.push(String::from_utf16_lossy(&buf[..n]));
                            }
                        }
                    }
                }
            }
            ReleaseStgMedium(&mut medium);
        }
    }
    out
}

fn dropped_names(data: &IDataObject) -> Vec<String> {
    dropped_paths(data)
        .into_iter()
        .filter_map(|full| {
            Path::new(&full)
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_owned)
        })
        .collect()
}

// 只在 UI STA 上访问。外部 Shell 调用可能处理嵌套消息，调用时不能持有 RefCell 的借用。
struct State {
    hwnd: HWND,
    zones: RefCell<Vec<(RECT, String)>>,
    copy: Cell<bool>,
    feedback: RefCell<Option<(RECT, &'static str)>>,
    dropped: RefCell<Option<(String, Vec<String>)>>,
}

pub struct DropTarget(Rc<State>);

impl DropTarget {
    /// 必须在窗口所属的 OleInitialize 线程上注册和注销。
    pub fn register(hwnd: HWND) -> Result<Self> {
        let state = Rc::new(State {
            hwnd,
            zones: RefCell::default(),
            copy: Cell::new(false),
            feedback: RefCell::default(),
            dropped: RefCell::default(),
        });
        let target: IDropTarget = Receiver {
            state: state.clone(),
            drag: RefCell::default(),
        }
        .into();
        unsafe { RegisterDragDrop(hwnd, &target)? };
        Ok(Self(state))
    }

    pub fn update(&self, zones: Vec<(RECT, String)>, copy: bool) {
        self.0.copy.set(copy);
        self.0.zones.replace(zones);
    }

    pub fn active(&self) -> Option<(RECT, String)> {
        self.0
            .feedback
            .borrow()
            .map(|(r, label)| (r, label.to_owned()))
    }

    pub fn take_dropped(&self) -> Option<(String, Vec<String>)> {
        self.0.dropped.borrow_mut().take()
    }
}

impl Drop for DropTarget {
    fn drop(&mut self) {
        unsafe {
            let _ = RevokeDragDrop(self.0.hwnd);
        }
    }
}

struct Drag {
    data: IDataObject,
    right: bool,
    target: Option<(String, IDropTarget)>,
}
impl Drop for Drag {
    fn drop(&mut self) {
        if let Some((_, target)) = self.target.take() {
            unsafe {
                let _ = target.DragLeave();
            }
        }
    }
}

fn has_unicode_text(data: &IDataObject) -> bool {
    let format = FORMATETC {
        cfFormat: 13, // CF_UNICODETEXT
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    };
    unsafe { data.QueryGetData(&format).is_ok() }
}

fn save_dropped_text(data: &IDataObject, dir: &str) -> Option<String> {
    let format = FORMATETC {
        cfFormat: 13, // CF_UNICODETEXT
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    };
    let text = unsafe {
        let mut medium = data.GetData(&format).ok()?;
        let mut s = String::new();
        if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            let max_u16 = (GlobalSize(medium.u.hGlobal) / 2).min(65536);
            let ptr = GlobalLock(medium.u.hGlobal).cast::<u16>();
            if !ptr.is_null() {
                if max_u16 > 0 {
                    let slice = std::slice::from_raw_parts(ptr, max_u16);
                    let len = slice.iter().position(|&ch| ch == 0).unwrap_or(slice.len());
                    s = String::from_utf16_lossy(&slice[..len]);
                }
                let _ = GlobalUnlock(medium.u.hGlobal);
            }
        }
        ReleaseStgMedium(&mut medium);
        s
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stamp = shell::now();
    // 严格拦截 \r/\n 等控制字符与空白，防止 .url INI 键注入（如 IconFile=\\attacker\... SMB 凭据外泄）。
    let is_url = (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        && trimmed.len() < 1024;
    let (name, body) = if is_url {
        let host = trimmed
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap_or("link")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
            .take(28)
            .collect::<String>();
        let stem = if host.is_empty() {
            format!("网页链接-{stamp}")
        } else {
            format!("{host}-{stamp}")
        };
        (
            format!("{stem}.url"),
            format!("[InternetShortcut]\r\nURL={trimmed}\r\n"),
        )
    } else {
        (format!("文本片段-{stamp}.txt"), trimmed.to_owned())
    };
    let full = std::path::Path::new(dir).join(&name);
    std::fs::write(full, body).ok()?;
    Some(name)
}

#[implement(IDropTarget)]
struct Receiver {
    state: Rc<State>,
    drag: RefCell<Option<Drag>>,
}

impl Receiver_Impl {
    fn hover(&self, zone: Option<RECT>, effect: DROPEFFECT, shelf: bool) {
        let next = zone.map(|r| {
            (
                r,
                if shelf && (effect.0 & 7) != 0 {
                    "加入暂存架"
                } else {
                    match effect.0 & 7 {
                        1 => "复制到这里",
                        2 => "移动到这里",
                        4 => "创建快捷方式",
                        _ => "此处不可放置",
                    }
                },
            )
        });
        if self.state.feedback.replace(next) != next {
            unsafe {
                let _ = PostMessageW(
                    Some(self.state.hwnd),
                    WM_DRAG,
                    WPARAM(effect.0 as usize),
                    LPARAM(0),
                );
            }
        }
    }

    fn dispatch(&self, keys: u32, pt: POINTL, out: *mut DROPEFFECT, dropping: bool) -> Result<()> {
        let Some(out) = (unsafe { out.as_mut() }) else {
            return Ok(());
        };
        let allowed = std::mem::replace(out, DROPEFFECT_NONE);
        let Some(mut drag) = self.drag.take() else {
            return Ok(());
        };
        let mut p = POINT { x: pt.x, y: pt.y };
        unsafe {
            let _ = ScreenToClient(self.state.hwnd, &mut p);
        }
        let hit = self
            .state
            .zones
            .borrow()
            .iter()
            .rev()
            .find(|(r, _)| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
            .cloned();
        if drag.target.as_ref().map(|(path, _)| path) != hit.as_ref().map(|(_, path)| path)
            && let Some((_, target)) = drag.target.take()
        {
            unsafe {
                let _ = target.DragLeave();
            }
        }
        let mut zone = None;
        let mut is_shelf = false;
        if let Some((rect, path)) = hit {
            zone = Some(rect);
            if path == SHELF_URI {
                is_shelf = true;
                // Drop Shelf 虚拟暂存架：DragOver 阶段仅做零拷贝 QueryGetData 探测，Drop 时才读取路径。
                if !dropping {
                    if has_hdrop(&drag.data) {
                        *out = DROPEFFECT_LINK;
                    }
                } else {
                    let paths = dropped_paths(&drag.data);
                    if !paths.is_empty() {
                        *out = DROPEFFECT_LINK;
                        self.state.dropped.replace(Some((path, paths)));
                    }
                }
            } else {
            let intent = MODIFIERKEYS_FLAGS(folder_keys(
                keys,
                allowed.0,
                self.state.copy.get(),
                drag.right,
                path == BIN,
            ));
            let mut chosen = allowed;
            let preview = unsafe {
                if let Some((_, target)) = &drag.target {
                    target.DragOver(intent, pt, &mut chosen)
                } else {
                    (|| -> Result<()> {
                        let item: IShellItem =
                            SHCreateItemFromParsingName(&HSTRING::from(&path), None)?;
                        let target: IDropTarget = item.BindToHandler(None, &BHID_SFUIObject)?;
                        target.DragEnter(&drag.data, intent, pt, &mut chosen)?;
                        drag.target = Some((path.clone(), target));
                        Ok(())
                    })()
                }
            };
            if preview.is_ok() && chosen.0 & 7 != 0 {
                if !dropping {
                    *out = chosen;
                } else if let Some((target_path, target)) = drag.target.take() {
                    // 投放到收件箱前先记录源文件名，面板关闭时也能准确更新到达顺序。
                    let names = if target_path != BIN {
                        dropped_names(&drag.data)
                    } else {
                        Vec::new()
                    };
                    // Shell 优化移动有时会返回 NONE。原样转交给源，避免重复删除文件。
                    let mut performed = allowed;
                    if unsafe { target.Drop(&drag.data, intent, pt, &mut performed) }.is_ok() {
                        *out = performed;
                        if !names.is_empty() {
                            self.state.dropped.replace(Some((target_path, names)));
                        }
                    }
                }
            } else if path != BIN && has_unicode_text(&drag.data) {
                if !dropping {
                    *out = DROPEFFECT_COPY;
                } else if let Some(saved_name) = save_dropped_text(&drag.data, &path) {
                    *out = DROPEFFECT_COPY;
                    self.state.dropped.replace(Some((path, vec![saved_name])));
                }
            }
            }
        }
        if dropping {
            self.hover(None, *out, false);
            unsafe {
                let _ = PostMessageW(Some(self.state.hwnd), WM_CHANGED, WPARAM(0), LPARAM(0));
            }
        } else {
            self.drag.replace(Some(drag));
            self.hover(zone, *out, is_shelf);
        }
        Ok(())
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Receiver_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        out: *mut DROPEFFECT,
    ) -> Result<()> {
        self.DragLeave()?;
        self.drag.replace(Some(Drag {
            data: data.ok()?.clone(),
            right: keys.0 & 2 != 0,
            target: None,
        }));
        self.dispatch(keys.0, *pt, out, false)
    }
    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        self.dispatch(keys.0, *pt, out, false)
    }
    fn DragLeave(&self) -> Result<()> {
        drop(self.drag.take());
        self.hover(None, DROPEFFECT_NONE, false);
        Ok(())
    }
    fn Drop(
        &self,
        _data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        out: *mut DROPEFFECT,
    ) -> Result<()> {
        self.dispatch(keys.0, *pt, out, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Graphics::Gdi::ClientToScreen,
        UI::{Shell::BHID_DataObject, WindowsAndMessaging::*},
    };
    use windows::core::w;

    #[test]
    fn shell_transfer_is_real_and_modifiers_work() -> Result<()> {
        unsafe {
            OleInitialize(None)?;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                120,
                120,
                None,
                None,
                None,
                None,
            )?;
            let handler = DropTarget::register(hwnd)?;
            let target: IDropTarget = Receiver {
                state: handler.0.clone(),
                drag: RefCell::default(),
            }
            .into();
            let root = std::env::temp_dir().join(format!(
                "YukiDesk-test-{}-{}",
                std::process::id(),
                shell::now()
            ));
            fs::create_dir(&root).unwrap();
            let dest = root.join("收件箱");
            fs::create_dir(&dest).unwrap();
            let rect = RECT {
                left: 0,
                top: 0,
                right: 100,
                bottom: 100,
            };
            let mut p = POINT { x: 50, y: 50 };
            assert!(ClientToScreen(hwnd, &mut p).as_bool());
            let point = POINTL { x: p.x, y: p.y };
            for (copy, key, allowed, expected) in [
                (false, 0, 7, 2),
                (true, 0, 7, 1),
                (true, 4, 7, 2),
                (false, 8, 7, 1),
                (false, 0, 1, 1),
            ] {
                let name = format!("资料-{copy}-{key}-{allowed}.txt");
                let file = root.join(&name);
                fs::write(&file, "YukiDesk").unwrap();
                let item: IShellItem =
                    SHCreateItemFromParsingName(&HSTRING::from(file.as_path()), None)?;
                let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
                handler.update(vec![(rect, dest.to_string_lossy().into())], copy);
                let mut effect = DROPEFFECT(allowed);
                target.DragEnter(&data, MODIFIERKEYS_FLAGS(1), point, &mut effect)?;
                effect = DROPEFFECT(allowed);
                target.DragOver(MODIFIERKEYS_FLAGS(key | 1), point, &mut effect)?;
                assert_eq!(effect.0, expected);
                assert_eq!(handler.active().unwrap().0, rect);
                effect = DROPEFFECT(allowed);
                target.Drop(&data, MODIFIERKEYS_FLAGS(key), point, &mut effect)?;
                assert!(handler.active().is_none());
                assert_eq!(fs::read_to_string(dest.join(name)).unwrap(), "YukiDesk");
                assert_eq!(file.exists(), expected == 1);
            }
            drop(target);
            drop(handler);
            DestroyWindow(hwnd)?;
            OleUninitialize();
            fs::remove_dir_all(root).unwrap();
        }
        Ok(())
    }
}
