use super::*;
use std::sync::Arc;
use std::{
    os::windows::fs::MetadataExt,
    ptr,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, FILETIME, POINT, PROPERTYKEY, SIZE, SYSTEMTIME, WAIT_OBJECT_0},
        Graphics::Gdi::*,
        Storage::FileSystem::*,
        System::{
            Com::{CoTaskMemFree, IDataObject},
            Ole::*,
            SystemInformation::GetSystemTimeAsFileTime,
            SystemServices::SFGAO_FOLDER,
            Threading::WaitForSingleObject,
            Time::*,
        },
        UI::{
            Shell::{Common::ITEMIDLIST, PropertiesSystem::PSGetPropertyKeyFromName, *},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Interface, PCSTR, PCWSTR, PWSTR, Result, s, w},
};

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub path: String,
    pub folder: bool,
    pub modified: u64,
    pub size: u64,
    pub offline: bool,
    // 回收站下不同位置的同名文件只能凭 PIDL 区分，不能据显示名反推文件系统路径。
    recycled: Option<Vec<u8>>,
}

impl Item {
    fn file(entry: fs::DirEntry) -> Option<Self> {
        let meta = entry.metadata().ok()?;
        Some(Self {
            name: entry.file_name().into_string().ok()?,
            path: entry.path().into_os_string().into_string().ok()?,
            folder: meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
            modified: meta.last_write_time(),
            size: meta.file_size(),
            offline: meta.file_attributes() & (0x1000 | 0x40000 | 0x400000) != 0,
            recycled: None,
        })
    }

    fn id(&self) -> Result<Pidl> {
        if let Some(bytes) = &self.recycled {
            Ok(Pidl::Bytes(bytes.clone()))
        } else {
            Pidl::parse(&self.path)
        }
    }

    fn shell_item(&self) -> Result<IShellItem> {
        unsafe {
            if let Some(bytes) = &self.recycled {
                SHCreateItemFromIDList(bytes.as_ptr().cast())
            } else {
                SHCreateItemFromParsingName(&HSTRING::from(&self.path), None)
            }
        }
    }
}

enum Pidl {
    Shell(*mut ITEMIDLIST),
    Bytes(Vec<u8>),
}
impl Pidl {
    fn parse(path: &str) -> Result<Self> {
        let mut raw = ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(path), None, &mut raw, 0, None)? };
        Ok(Self::Shell(raw))
    }

    fn raw(&self) -> *const ITEMIDLIST {
        match self {
            Self::Shell(raw) => *raw,
            Self::Bytes(bytes) => bytes.as_ptr().cast(),
        }
    }
}
impl Drop for Pidl {
    fn drop(&mut self) {
        if let Self::Shell(raw) = self {
            unsafe {
                CoTaskMemFree(Some((*raw).cast()));
            }
        }
    }
}

pub(super) fn configured_folder(owner: HWND, path: &str, name: Option<&str>) -> Result<()> {
    let item = Item {
        name: String::new(),
        path: path.into(),
        folder: true,
        modified: 0,
        size: 0,
        offline: false,
        recycled: None,
    };
    if let Some(name) = name {
        rename(owner, &item, name)
    } else {
        command(owner, &[&item], path, "delete")
    }
}

pub fn reveal(item: &Item) -> Result<()> {
    let id = item.id()?;
    unsafe { SHOpenFolderAndSelectItems(id.raw(), None, 0) }
}

fn take(value: PWSTR) -> String {
    unsafe {
        let result = value.to_string().unwrap_or_default();
        CoTaskMemFree(Some(value.as_ptr().cast()));
        result
    }
}

fn ft(time: FILETIME) -> u64 {
    (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64
}
fn convert(time: u64, local: bool) -> SYSTEMTIME {
    let utc = FILETIME {
        dwLowDateTime: time as u32,
        dwHighDateTime: (time >> 32) as u32,
    };
    let mut t = utc;
    let mut result = SYSTEMTIME::default();
    unsafe {
        if local {
            let _ = FileTimeToLocalFileTime(&utc, &mut t);
        }
        let _ = FileTimeToSystemTime(&t, &mut result);
    }
    result
}
pub fn now() -> u64 {
    ft(unsafe { GetSystemTimeAsFileTime() })
}
pub fn local_day(time: u64) -> (u16, u16, u16) {
    let s = convert(time, true);
    (s.wYear, s.wMonth, s.wDay)
}
pub fn iso(time: u64) -> String {
    let s = convert(time, false);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute, s.wSecond
    )
}
pub fn date(time: u64) -> String {
    if time == 0 {
        return String::new();
    }
    let s = convert(time, true);
    format!(
        "{:02}-{:02} {:02}:{:02}",
        s.wMonth, s.wDay, s.wHour, s.wMinute
    )
}

fn recycled() -> Result<Vec<Item>> {
    let mut result = Vec::new();
    unsafe {
        let bin: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(BIN), None)?;
        let iter: IEnumShellItems = bin.BindToHandler(None, &BHID_EnumItems)?;
        let mut from = PROPERTYKEY::default();
        let mut deleted = PROPERTYKEY::default();
        let _ = PSGetPropertyKeyFromName(w!("System.Recycle.DeletedFrom"), &mut from);
        let _ = PSGetPropertyKeyFromName(w!("System.Recycle.DateDeleted"), &mut deleted);
        loop {
            let mut next = [None];
            iter.Next(&mut next, None)?;
            let Some(item) = next[0].take() else { break };
            let Ok(display) = item.GetDisplayName(SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let name = take(display);
            let Ok(id) = SHGetIDListFromObject(&item) else {
                continue;
            };
            let pidl = Pidl::Shell(id);
            let len = ILGetSize(Some(pidl.raw())) as usize;
            if len < 2 {
                continue;
            }
            let bytes = std::slice::from_raw_parts(pidl.raw().cast::<u8>(), len).to_vec();
            let props = item.cast::<IShellItem2>().ok();
            result.push(Item {
                name,
                recycled: Some(bytes),
                path: props
                    .as_ref()
                    .and_then(|i| i.GetString(&from).ok())
                    .map(take)
                    .unwrap_or_default(),
                folder: item
                    .GetAttributes(SFGAO_FOLDER)
                    .is_ok_and(|a| a.contains(SFGAO_FOLDER)),
                modified: props
                    .as_ref()
                    .and_then(|i| i.GetFileTime(&deleted).ok())
                    .map(ft)
                    .unwrap_or_default(),
                size: 0,
                offline: false,
            });
        }
    }
    Ok(result)
}

fn bin_state() -> Option<(i64, i64)> {
    let mut s = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut s).ok()? };
    Some((s.i64NumItems, s.i64Size))
}

#[derive(Clone)]
pub struct Image {
    pub bytes: Vec<u8>,
    pub w: u32,
    pub h: u32,
}
fn image(item: &Item, preview: bool) -> Option<Image> {
    if item.offline {
        return None;
    }
    if preview || item.recycled.is_some() {
        return extract(item, preview);
    }
    // 只缓存常规图标。路径和修改时间共同标识，避免同名替换后继续展示旧图标。
    type IconCache = std::sync::Mutex<std::collections::VecDeque<(String, u64, Image)>>;
    static ICONS: std::sync::OnceLock<IconCache> = std::sync::OnceLock::new();
    let cache = ICONS.get_or_init(Default::default);
    if let Some((_, _, icon)) = cache
        .lock()
        .ok()?
        .iter()
        .find(|(p, m, _)| p == &item.path && *m == item.modified)
    {
        return Some(icon.clone());
    }
    let icon = extract(item, false)?;
    let mut entries = cache.lock().ok()?;
    if entries.len() >= 96 {
        entries.pop_front();
    }
    entries.push_back((item.path.clone(), item.modified, icon.clone()));
    Some(icon)
}

// 仅预取本地目录首屏。云文件、网络共享、大图预览与回收站都按需读取。
pub fn preload(paths: &[String]) {
    let local = paths
        .iter()
        .filter(|p| !p.starts_with(r"\\"))
        .take(6)
        .cloned()
        .collect::<Vec<_>>();
    if local.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        if unsafe { OleInitialize(None) }.is_err() {
            return;
        }
        for p in local {
            if let Ok(entries) = fs::read_dir(p) {
                for item in entries.flatten().take(12).filter_map(Item::file) {
                    let _ = image(&item, false);
                }
            }
        }
        unsafe {
            OleUninitialize();
        }
    });
}
fn extract(item: &Item, preview: bool) -> Option<Image> {
    let factory = item
        .shell_item()
        .ok()?
        .cast::<IShellItemImageFactory>()
        .ok()?;
    let side = if preview { 512 } else { 72 };
    let flags = if preview {
        SIIGBF_RESIZETOFIT
    } else {
        SIIGBF_ICONONLY
    };
    unsafe {
        let bitmap = factory.GetImage(SIZE { cx: side, cy: side }, flags).ok()?;
        let result = read_pixels(bitmap, side);
        let _ = DeleteObject(bitmap.into());
        result
    }
}
fn read_pixels(bitmap: HBITMAP, limit: i32) -> Option<Image> {
    unsafe {
        let mut meta = BITMAP::default();
        if GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some(ptr::addr_of_mut!(meta).cast()),
        ) == 0
        {
            return None;
        }
        let (width, height) = (meta.bmWidth, meta.bmHeight);
        if !(1..=limit).contains(&width) || !(1..=limit).contains(&height) {
            return None;
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bytes = vec![0u8; width as usize * height as usize * 4];
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(bytes.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = ReleaseDC(None, dc);
        if lines != height {
            return None;
        }
        if bytes.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
            for p in bytes.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        }
        Some(Image {
            bytes,
            w: width as u32,
            h: height as u32,
        })
    }
}

pub enum Job {
    Reload,
    Image(u64, usize, bool),
}
pub enum Update {
    Entries(u64, Arc<Vec<Item>>),
    Icon(u64, usize, bool, Option<Image>),
    Error(String),
}

/// 按面板生命周期启动 STA。用监视句柄捕获目录变化，图标只提取视口内的项目。
pub fn watch(path: String) -> (Sender<Job>, Receiver<Update>) {
    let (send, jobs) = mpsc::channel();
    let (events, receive) = mpsc::channel();
    std::thread::spawn(move || {
        if unsafe { OleInitialize(None) }.is_err() {
            let _ = events.send(Update::Error("无法启动 Windows Shell".into()));
            return;
        }
        let bin = path == BIN;
        let handle = if bin {
            None
        } else {
            unsafe {
                FindFirstChangeNotificationW(
                    &HSTRING::from(&path),
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SIZE,
                )
                .ok()
            }
        };
        let mut totals = None;
        let mut items = Arc::new(Vec::new());
        let mut revision = 0;
        let mut reload = true;
        let mut last = std::time::Instant::now();
        let mut checked = last;
        loop {
            if reload {
                if bin {
                    totals = bin_state();
                }
                let data = if bin {
                    recycled().map_err(|e| e.to_string())
                } else {
                    fs::read_dir(&path)
                        .map(|i| i.flatten().filter_map(Item::file).collect())
                        .map_err(|e| e.to_string())
                };
                revision += 1;
                let message = match data {
                    Ok(entries) => {
                        items = Arc::new(entries);
                        Update::Entries(revision, items.clone())
                    }
                    Err(error) => {
                        items = Arc::new(Vec::new());
                        Update::Error(error)
                    }
                };
                if events.send(message).is_err() {
                    break;
                }
                last = std::time::Instant::now();
                checked = last;
                reload = false;
            }
            match jobs.recv_timeout(Duration::from_millis(350)) {
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(Job::Reload) => reload = true,
                Ok(Job::Image(id, i, preview)) if id == revision && i < items.len() => {
                    let pixels = image(&items[i], preview);
                    if events.send(Update::Icon(id, i, preview, pixels)).is_err() {
                        break;
                    }
                }
                _ => {}
            }
            if !reload && last.elapsed() >= Duration::from_millis(300) {
                if let Some(h) = handle {
                    if unsafe { WaitForSingleObject(h, 0) } == WAIT_OBJECT_0 {
                        unsafe {
                            let _ = FindNextChangeNotification(h);
                        }
                        reload = true;
                    }
                } else if bin {
                    if checked.elapsed() >= Duration::from_secs(2) {
                        checked = std::time::Instant::now();
                        reload = totals != bin_state() || last.elapsed() >= Duration::from_secs(30);
                    }
                } else {
                    reload = last.elapsed() >= Duration::from_secs(5);
                }
            }
        }
        unsafe {
            if let Some(h) = handle {
                let _ = FindCloseChangeNotification(h);
            }
            OleUninitialize();
        }
    });
    (send, receive)
}

fn object<T: Interface>(owner: HWND, items: &[&Item]) -> Result<T> {
    let ids: Vec<_> = items.iter().map(|item| item.id()).collect::<Result<_>>()?;
    let first = ids.first().ok_or(E_INVALIDARG)?;
    unsafe {
        let folder: IShellFolder = SHBindToParent(first.raw(), None)?;
        let children: Vec<_> = ids
            .iter()
            .map(|id| ILFindLastID(id.raw()) as *const _)
            .collect();
        folder.GetUIObjectOf(owner, &children, None)
    }
}
pub fn drag(owner: HWND, items: &[&Item], bin: bool) -> Result<()> {
    let data: IDataObject = object(owner, items)?;
    unsafe {
        if let Ok(cap) = data.cast::<IDataObjectAsyncCapability>() {
            let _ = cap.SetAsyncMode(true);
        }
        SHDoDragDrop(
            Some(owner),
            &data,
            None,
            if bin { DROPEFFECT_MOVE } else { DROPEFFECT(7) },
        )?;
    }
    Ok(())
}

struct Menu(HMENU);
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}
impl Menu {
    fn select(&self, owner: HWND) -> usize {
        unsafe {
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            TrackPopupMenu(
                self.0,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                owner,
                None,
            )
            .0 as usize
        }
    }
}
pub fn menu(owner: HWND, entries: &[&str]) -> usize {
    unsafe {
        let Ok(raw) = CreatePopupMenu() else { return 0 };
        let menu = Menu(raw);
        for (i, label) in entries.iter().enumerate() {
            if !label.is_empty() {
                let _ = AppendMenuW(raw, MF_STRING, i + 1, &HSTRING::from(*label));
            }
        }
        menu.select(owner)
    }
}

pub fn command(owner: HWND, items: &[&Item], path: &str, verb: &str) -> Result<()> {
    unsafe {
        if verb == "empty" {
            return SHEmptyRecycleBinW(Some(owner), PCWSTR::null(), 0);
        }
        let context: IContextMenu = if verb == "paste" {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
            let folder: IShellFolder = item.BindToHandler(None, &BHID_SFObject)?;
            folder.CreateViewObject(owner)?
        } else {
            object(owner, items)?
        };
        let menu = Menu(CreatePopupMenu()?);
        context
            .QueryContextMenu(menu.0, 0, 1, 0x7fff, CMF_NORMAL)
            .ok()?;
        let command = match verb {
            "undelete" => s!("undelete"),
            "copy" => s!("copy"),
            "cut" => s!("cut"),
            "paste" => s!("paste"),
            "delete" => s!("delete"),
            "properties" => s!("properties"),
            "menu" => {
                let id = menu.select(owner);
                if id == 0 {
                    return Ok(());
                }
                PCSTR((id - 1) as *const u8)
            }
            _ => return Err(E_INVALIDARG.into()),
        };
        let info = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: owner,
            lpVerb: command,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        context.InvokeCommand(&info)
    }
}

pub fn rename(owner: HWND, item: &Item, name: &str) -> Result<()> {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return Err(E_INVALIDARG.into());
    }
    let id = item.id()?;
    unsafe {
        let folder: IShellFolder = SHBindToParent(id.raw(), None)?;
        folder.SetNameOf(
            Some(owner),
            ILFindLastID(id.raw()),
            &HSTRING::from(name),
            SHGDNF(SHGDN_INFOLDER.0 | SHGDN_FORPARSING.0),
            None,
        )
    }
}

pub fn open(owner: HWND, path: &str) -> bool {
    (unsafe {
        ShellExecuteW(
            Some(owner),
            PCWSTR::null(),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    }
    .0 as isize)
        > 32
}
