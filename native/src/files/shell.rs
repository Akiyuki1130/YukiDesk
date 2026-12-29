use super::*;
mod icons;
mod preload;
pub(super) use icons::fill_cached;
pub use preload::Preloader;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::{
    os::windows::fs::MetadataExt,
    ptr,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, E_INVALIDARG, FILETIME, HANDLE, PROPERTYKEY, SIZE, SYSTEMTIME,
            WAIT_FAILED, WAIT_OBJECT_0,
        },
        Graphics::Gdi::*,
        Storage::FileSystem::*,
        System::{
            Com::{CoTaskMemFree, IDataObject},
            Ole::*,
            SystemInformation::GetSystemTimeAsFileTime,
            SystemServices::SFGAO_FOLDER,
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
            Time::*,
        },
        UI::{
            Shell::{Common::ITEMIDLIST, PropertiesSystem::PSGetPropertyKeyFromName, *},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Interface, PCSTR, PCWSTR, PSTR, PWSTR, Result, s, w},
};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Item {
    pub name: String,
    pub path: String,
    pub folder: bool,
    pub modified: u64,
    pub created: u64,
    pub size: u64,
    pub offline: bool,
    // 回收站下不同位置的同名文件只能凭 PIDL 区分，不能据显示名反推文件系统路径。
    recycled: Option<Vec<u8>>,
}

impl Item {
    fn file(entry: fs::DirEntry) -> Option<Self> {
        Self::from_entry(entry, false)
    }

    fn from_entry(entry: fs::DirEntry, prefetch: bool) -> Option<Self> {
        let meta = entry.metadata().ok()?;
        let attrs = meta.file_attributes();
        let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        // 隐藏系统元数据文件（如 desktop.ini、Thumbs.db）；目录仅过滤 HIDDEN，避免误杀带自定义图标（+S）的可见子目录。
        let hidden_mask = if is_dir {
            FILE_ATTRIBUTE_HIDDEN.0
        } else {
            FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0
        };
        if attrs & hidden_mask != 0 {
            return None;
        }
        let offline = attrs
            & (FILE_ATTRIBUTE_OFFLINE.0
                | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0)
            != 0;
        if prefetch && (offline || attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0) {
            return None;
        }
        Some(Self {
            name: entry.file_name().into_string().ok()?,
            path: entry.path().into_os_string().into_string().ok()?,
            folder: is_dir,
            modified: meta.last_write_time(),
            created: meta.creation_time(),
            size: meta.file_size(),
            offline,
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
        created: 0,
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
        let mut size_key = PROPERTYKEY::default();
        let _ = PSGetPropertyKeyFromName(w!("System.Recycle.DeletedFrom"), &mut from);
        let _ = PSGetPropertyKeyFromName(w!("System.Recycle.DateDeleted"), &mut deleted);
        let _ = PSGetPropertyKeyFromName(w!("System.Size"), &mut size_key);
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
                created: 0,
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
                size: props
                    .as_ref()
                    .and_then(|i| i.GetUInt64(&size_key).ok())
                    .unwrap_or_default(),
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

pub type Image = Arc<Pixels>;
pub struct Pixels {
    pub id: u64,
    pub bytes: Vec<u8>,
    pub w: u32,
    pub h: u32,
}
impl Pixels {
    pub fn new(w: u32, h: u32, bytes: Vec<u8>) -> Self {
        Self {
            id: crate::draw::next_bitmap_id(),
            bytes,
            w,
            h,
        }
    }
}
pub fn preview_file_raw(path: &str) -> Option<Image> {
    let item = Item {
        name: std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path)
            .to_owned(),
        path: path.to_owned(),
        recycled: None,
        folder: false,
        created: 0,
        modified: 0,
        size: 0,
        offline: false,
    };
    extract(&item, true)
}

fn image(item: &Item, preview: bool) -> Option<Image> {
    if item.offline {
        // 离线按需文件（OneDrive 等）不触发云端下载，直接使用 L1 扩展名图标。
        return (!preview).then(|| icons::load_class(item)).flatten();
    }
    if preview || item.recycled.is_some() {
        return extract(item, preview);
    }
    icons::load(item)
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
    let load = |n: i32| unsafe {
        let bitmap = factory.GetImage(SIZE { cx: n, cy: n }, flags).ok()?;
        let result = read_pixels(bitmap, n);
        let _ = DeleteObject(bitmap.into());
        result
    };
    let icon = load(side)?;
    // 部分关联程序只提供 48px 图标。Shell 在更大的画布上将它居中并加一圈方框。
    // 用原始档位重取这种图标，保留真正的文件图案和预览图。
    if !preview && has_shell_frame(&icon) {
        return load(48).or(Some(icon));
    }
    Some(icon)
}
fn has_shell_frame(image: &Pixels) -> bool {
    let n = image.w as usize;
    if n <= 48 || image.w != image.h {
        return false;
    }
    let alpha = |x: usize, y: usize| image.bytes[(y * n + x) * 4 + 3];
    // 四边都是低透明度的完整边线，且与中间的图案隔开数个透明像素。
    let edge = |x, y| (1..=110).contains(&alpha(x, y));
    (4..n - 4).all(|i| edge(i, 0) && edge(i, n - 1) && edge(0, i) && edge(n - 1, i))
        && (4..n - 4).all(|i| alpha(i, 4) == 0 && alpha(i, n - 5) == 0)
}
fn premultiply(bytes: &mut [u8]) {
    let pixels = bytes.as_chunks_mut::<4>().0;
    if pixels.iter().all(|p| p[3] == 0) {
        for p in pixels {
            p[3] = 255;
        }
    } else if pixels.iter().any(|p| p[..3].iter().any(|c| *c > p[3])) {
        // Shell 位图有时使用直通 alpha。Direct2D 的 BGRA 目标要求预乘。
        for p in pixels {
            let a = u16::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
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
        premultiply(&mut bytes);
        Some(Arc::new(Pixels::new(width as u32, height as u32, bytes)))
    }
}

pub enum Job {
    Reload,
    Icons(u64, Vec<usize>),
    Preview(u64, usize),
}
pub enum Update {
    Entries(u64, Arc<Vec<Item>>),
    Icon(u64, usize, bool, Option<Image>),
    Error(String),
}

struct WakeEvent(isize);
impl Drop for WakeEvent {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.0 as *mut _));
            }
        }
    }
}

/// 附带 Win32 Event 唤醒能力的任务发送端：目录线程在空闲时以 INFINITE 深度睡眠，零 350ms 空轮询。
#[derive(Clone)]
pub struct JobSender {
    tx: Option<Sender<Job>>,
    wake: Arc<WakeEvent>,
    stop: Arc<AtomicBool>,
}

impl JobSender {
    pub fn send(&self, job: Job) -> std::result::Result<(), mpsc::SendError<Job>> {
        let Some(tx) = self.tx.as_ref() else {
            return Err(mpsc::SendError(job));
        };
        let res = tx.send(job);
        if res.is_ok() && self.wake.0 != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.wake.0 as *mut _));
            }
        }
        res
    }
}

impl Drop for JobSender {
    fn drop(&mut self) {
        // 先关闭发送通道，再标记停止并唤醒工作线程，彻底杜绝线程醒来仍见到未关闭通道再睡死的竞态。
        drop(self.tx.take());
        if Arc::strong_count(&self.stop) == 2 {
            self.stop.store(true, Ordering::Release);
            if self.wake.0 != 0 {
                unsafe {
                    let _ = SetEvent(HANDLE(self.wake.0 as *mut _));
                }
            }
        }
    }
}

/// 按面板生命周期启动 STA。事件驱动等待任务与目录变更，空闲 0 唤醒、变更 <10ms 响应。
pub(super) type DirectorySnapshot = Arc<Mutex<Option<Update>>>;

pub fn watch(path: String) -> (JobSender, Receiver<Update>, DirectorySnapshot) {
    let (tx, jobs) = mpsc::channel();
    let (events, receive) = mpsc::channel();
    let wake_raw = unsafe { CreateEventW(None, false, false, None) }
        .map(|h| h.0 as isize)
        .unwrap_or(0);
    let wake = Arc::new(WakeEvent(wake_raw));
    let worker_wake = wake.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    // 菜单打开时面板保留旧条目用于命中。后台只保留最新快照。
    let snapshot: DirectorySnapshot = Arc::default();
    let latest = snapshot.clone();
    std::thread::spawn(move || {
        if unsafe { OleInitialize(None) }.is_err() {
            *latest.lock().unwrap() = Some(Update::Error("无法启动 Windows Shell".into()));
            return;
        }
        let bin = path == BIN;
        let mut handle = if bin {
            None
        } else {
            unsafe {
                FindFirstChangeNotificationW(
                    &HSTRING::from(&path),
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SIZE,
                )
                .ok()
            }
        };
        let mut totals = None;
        let mut items = Arc::new(Vec::new());
        let mut revision = 0;
        let mut valid = false;
        let mut reload = true;
        let mut last = std::time::Instant::now();
        let mut pending = Vec::new();
        let mut dirty_since: Option<std::time::Instant> = None;
        let mut disconnected = false;
        loop {
            if reload {
                dirty_since = None;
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
                // Windows 菜单、拖放和目录通知可能先后请求同一次刷新。内容没有变时
                // 保留原版本和未完成的图标队列，避免取消菜单后重刷整页。
                if !valid || data.as_ref().ok() != Some(items.as_ref()) {
                    pending.clear();
                    revision += 1;
                    valid = data.is_ok();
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
                    *latest.lock().unwrap() = Some(message);
                }
                last = std::time::Instant::now();
                reload = false;
            }
            loop {
                match jobs.try_recv() {
                    Ok(Job::Reload) => reload = true,
                    Ok(Job::Icons(id, mut indices)) if id == revision => {
                        indices.reverse();
                        pending = indices;
                    }
                    Ok(Job::Preview(id, i)) if id == revision && i < items.len() => {
                        let pixels = image(&items[i], true);
                        if events.send(Update::Icon(id, i, true, pixels)).is_err() {
                            disconnected = true;
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected || worker_stop.load(Ordering::Acquire) {
                break;
            }
            if reload {
                continue;
            }
            if let Some(i) = pending.pop()
                && let Some(item) = items.get(i)
            {
                let pixels = image(item, false);
                if events
                    .send(Update::Icon(revision, i, false, pixels))
                    .is_err()
                {
                    break;
                }
                continue;
            }
            // 对高频写入（如下载文件）做 150ms 防抖合并；空闲时事件驱动 INFINITE 休眠。
            let wait_ms = if let Some(since) = dirty_since {
                let rem = Duration::from_millis(150).saturating_sub(since.elapsed());
                if rem.is_zero() {
                    reload = true;
                    continue;
                }
                rem.as_millis() as u32
            } else if handle.is_some() {
                INFINITE
            } else if bin {
                2000
            } else {
                5000
            };
            if worker_wake.0 != 0 {
                let wake_h = HANDLE(worker_wake.0 as *mut _);
                if let Some(dir_h) = handle {
                    let handles = [wake_h, dir_h];
                    let res = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
                    if res == WAIT_FAILED {
                        // 目录句柄失效（如 U 盘拔出或目录被删除）时降级为低频轮询，防止 100% CPU 死循环。
                        unsafe {
                            let _ = FindCloseChangeNotification(dir_h);
                        }
                        handle = None;
                        std::thread::sleep(Duration::from_millis(200));
                    } else if res.0 == WAIT_OBJECT_0.0 + 1 {
                        if unsafe { FindNextChangeNotification(dir_h) }.is_err() {
                            unsafe {
                                let _ = FindCloseChangeNotification(dir_h);
                            }
                            handle = None;
                        }
                        if last.elapsed() >= Duration::from_millis(150) {
                            reload = true;
                        } else {
                            dirty_since.get_or_insert_with(std::time::Instant::now);
                        }
                    }
                } else {
                    let handles = [wake_h];
                    let res = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if res == WAIT_FAILED {
                        std::thread::sleep(Duration::from_millis(wait_ms.min(500) as u64));
                    }
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if bin {
                        reload = totals != bin_state() || last.elapsed() >= Duration::from_secs(30);
                    } else {
                        reload = last.elapsed() >= Duration::from_secs(5);
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(wait_ms.min(250) as u64));
            }
        }
        unsafe {
            if let Some(h) = handle {
                let _ = FindCloseChangeNotification(h);
            }
            OleUninitialize();
        }
    });
    (
        JobSender {
            tx: Some(tx),
            wake,
            stop,
        },
        receive,
        snapshot,
    )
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
// HMENU 仅用来向 Shell 查询可执行的命令，不交给系统绘制。命令 ID 只在
// 本次查询的 IContextMenu 上有效，必须与同一组 PIDL 和隐藏的 HMENU 一起保存。
pub(super) struct ShellCommands {
    context: IContextMenu,
    menu: Menu,
}

impl ShellCommands {
    pub fn query(owner: HWND, items: &[&Item], path: &str) -> Result<Self> {
        unsafe {
            let context: IContextMenu = if items.is_empty() {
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
            Ok(Self { context, menu })
        }
    }

    pub fn labels(&self) -> Vec<(u32, String)> {
        let mut commands = Vec::new();
        self.collect(self.menu.0, "", &mut commands);
        commands
    }

    fn collect(&self, menu: HMENU, parent: &str, commands: &mut Vec<(u32, String)>) {
        unsafe {
            for pos in 0..GetMenuItemCount(Some(menu)).min(128) {
                let state = GetMenuState(menu, pos as u32, MF_BYPOSITION);
                if state & (MF_DISABLED.0 | MF_GRAYED.0) != 0 {
                    continue;
                }
                let mut text = [0u16; 512];
                let n = GetMenuStringW(menu, pos as u32, Some(&mut text), MF_BYPOSITION);
                if n <= 0 {
                    continue;
                }
                let name = caption(&String::from_utf16_lossy(&text[..n as usize]));
                if name.is_empty() {
                    continue;
                }
                let sub = GetSubMenu(menu, pos);
                if !sub.is_invalid() {
                    // 动态子菜单、纯图形扩展由资源管理器中的原项目承接。
                    if parent.is_empty() {
                        self.collect(sub, &name, commands)
                    }
                    continue;
                }
                let id = GetMenuItemID(menu, pos);
                if !(1..=0x7fff).contains(&id) {
                    continue;
                }
                let mut verb = [0u16; 128];
                if self
                    .context
                    .GetCommandString(
                        (id - 1) as usize,
                        GCS_VERBW,
                        None,
                        PSTR(verb.as_mut_ptr().cast()),
                        verb.len() as u32,
                    )
                    .is_ok()
                {
                    let key = String::from_utf16_lossy(&verb)
                        .trim_end_matches('\0')
                        .to_ascii_lowercase();
                    if matches!(
                        key.as_str(),
                        "open"
                            | "copy"
                            | "cut"
                            | "delete"
                            | "rename"
                            | "paste"
                            | "properties"
                            | "undelete"
                    ) {
                        continue;
                    }
                }
                commands.push((
                    id,
                    if parent.is_empty() {
                        name
                    } else {
                        format!("{parent} · {name}")
                    },
                ));
            }
        }
    }

    pub fn run(&self, owner: HWND, id: u32) -> Result<()> {
        if !(1..=0x7fff).contains(&id) {
            return Err(E_INVALIDARG.into());
        }
        self.invoke(owner, PCSTR((id - 1) as *const u8))
    }

    fn invoke(&self, owner: HWND, verb: PCSTR) -> Result<()> {
        let info = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: owner,
            lpVerb: verb,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { self.context.InvokeCommand(&info) }
    }
}

fn caption(text: &str) -> String {
    let mut text = text.split('\t').next().unwrap_or("").trim().to_owned();
    if let Some(i) = text.rfind("(&")
        && text.as_bytes().get(i + 3) == Some(&b')')
    {
        text.replace_range(i..i + 4, "");
    }
    text.replace("&&", "\0")
        .replace('&', "")
        .replace('\0', "&")
        .trim()
        .to_owned()
}

#[cfg(test)]
#[test]
fn shell_captions_drop_mnemonics_and_shortcuts() {
    assert_eq!(caption("在此处打开(&O)\tCtrl+O"), "在此处打开");
    assert_eq!(caption("R&&D &tools"), "R&D tools");
    assert_eq!(caption("压缩到(&Z)…"), "压缩到…");
}

pub fn command(owner: HWND, items: &[&Item], path: &str, verb: &str) -> Result<()> {
    if verb == "empty" {
        return unsafe { SHEmptyRecycleBinW(Some(owner), PCWSTR::null(), 0) };
    }
    let command = match verb {
        "undelete" => s!("undelete"),
        "copy" => s!("copy"),
        "cut" => s!("cut"),
        "paste" => s!("paste"),
        "delete" => s!("delete"),
        "properties" => s!("properties"),
        _ => return Err(E_INVALIDARG.into()),
    };
    let items = if verb == "paste" { &[][..] } else { items };
    ShellCommands::query(owner, items, path)?.invoke(owner, command)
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

#[cfg(test)]
mod icon_tests {
    use super::*;
    #[test]
    fn shell_alpha_is_applied_once() {
        let mut bytes = [
            255, 255, 255, 12, 150, 150, 150, 51, 255, 255, 255, 0, 221, 148, 9, 255,
        ];
        premultiply(&mut bytes);
        let expected = [12, 12, 12, 12, 30, 30, 30, 51, 0, 0, 0, 0, 221, 148, 9, 255];
        assert_eq!(bytes, expected);
        premultiply(&mut bytes);
        assert_eq!(bytes, expected);
    }
    #[test]
    fn only_retry_padded_icons() {
        let mut icon = Pixels::new(72, 72, vec![0; 72 * 72 * 4]);
        for i in 0..72 {
            for pos in [i, 71 * 72 + i, i * 72, i * 72 + 71] {
                icon.bytes[pos * 4 + 3] = 51;
            }
        }
        assert!(has_shell_frame(&icon));
        icon.bytes[(72 * 4 + 32) * 4 + 3] = 255;
        assert!(!has_shell_frame(&icon))
    }
}
