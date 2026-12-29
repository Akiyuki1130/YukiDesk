//! 二级图标缓存：L1 按扩展名共享通用图标（兼容 OneDrive 离线文件零下载），
//! L2 为 O(1) HashMap + 字节预算 LRU（缓存独立图标）。Shell 调用始终在锁外执行。
use super::{Image, Item, Pixels, extract, premultiply};
use crate::draw::Dib;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, OnceLock},
};
use windows::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL},
        UI::{
            Shell::{
                SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
            },
            WindowsAndMessaging::{DI_MASK, DI_NORMAL, DestroyIcon, DrawIconEx},
        },
    },
    core::HSTRING,
};

// 最多保留 384 项或 12 MiB 像素数据。单元测试可按 LIMIT 校验精确淘汰。
const LIMIT: usize = 384;
const MAX_BYTES: usize = 12 * 1024 * 1024;
type Slot = Arc<OnceLock<Image>>;

struct Entry {
    modified: u64,
    size: u64,
    folder: bool,
    bytes: usize,
    tick: u64,
    slot: Slot,
}

impl Entry {
    fn matches(&self, item: &Item) -> bool {
        self.modified == item.modified
            && self.size == item.size
            && self.folder == item.folder
    }
}

struct Cache {
    limit: usize,
    entries: HashMap<String, Entry>,
    total_bytes: usize,
    tick: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Self::with_limit(LIMIT)
    }
}

impl Cache {
    fn with_limit(limit: usize) -> Self {
        Self {
            limit,
            entries: HashMap::new(),
            total_bytes: 0,
            tick: 0,
        }
    }

    fn touch(&mut self, item: &Item) -> Option<&Slot> {
        let entry = self.entries.get_mut(&item.path)?;
        if !entry.matches(item) {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        entry.tick = self.tick;
        Some(&entry.slot)
    }

    fn evict_one(&mut self) {
        if let Some(oldest) = self
            .entries
            .iter()
            .min_by_key(|(_, e)| e.tick)
            .map(|(k, _)| k.clone())
            && let Some(removed) = self.entries.remove(&oldest)
        {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        }
    }

    fn reserve(&mut self, item: &Item) -> Slot {
        if let Some(slot) = self.touch(item) {
            return slot.clone();
        }
        if let Some(old) = self.entries.remove(&item.path) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        while self.entries.len() >= self.limit
            || (self.total_bytes >= MAX_BYTES && !self.entries.is_empty())
        {
            self.evict_one();
        }
        let slot = Slot::default();
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(
            item.path.clone(),
            Entry {
                modified: item.modified,
                size: item.size,
                folder: item.folder,
                bytes: 0,
                tick: self.tick,
                slot: slot.clone(),
            },
        );
        slot
    }

    fn note_bytes(&mut self, path: &str, bytes: usize) {
        if let Some(entry) = self.entries.get_mut(path)
            && entry.bytes == 0
        {
            entry.bytes = bytes;
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            while self.total_bytes > MAX_BYTES && self.entries.len() > 1 {
                self.evict_one();
            }
        }
    }

    fn fill(
        &mut self,
        items: &[Item],
        visible: &[usize],
        loaded: &mut HashMap<usize, Option<Image>>,
    ) {
        for &i in visible {
            let item = &items[i];
            if item.offline || item.recycled.is_some() || loaded.contains_key(&i) {
                continue;
            }
            // 只读已经就绪的槽。提取中或未命中时由目录线程负责等待或补取。
            if let Some(icon) = self.touch(item).and_then(|slot| slot.get()) {
                loaded.insert(i, Some(icon.clone()));
            }
        }
    }
}

/// L1 通用文件扩展名图标键（排除可能含独立图标的可执行文件/快捷方式/图标包和本地目录）。
fn class_key(item: &Item) -> Option<String> {
    if item.recycled.is_some() {
        return None;
    }
    if item.folder {
        return item.offline.then(|| "<dir>".to_owned());
    }
    let ext = item
        .name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !item.offline
        && matches!(
            ext.as_str(),
            "exe" | "ico" | "lnk" | "url" | "cur" | "ani" | "msc" | "scr" | "cpl" | "dll" | "msi"
                | "appx" | "msix"
        )
    {
        return None;
    }
    Some(format!(".{ext}"))
}

fn extract_class_icon(key: &str) -> Option<Image> {
    let (fake_name, attrs) = if key == "<dir>" {
        ("folder".to_owned(), FILE_ATTRIBUTE_DIRECTORY)
    } else {
        (format!("file{key}"), FILE_ATTRIBUTE_NORMAL)
    };
    unsafe {
        let mut info = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(
            &HSTRING::from(&fake_name),
            attrs,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        );
        if ok == 0 || info.hIcon.is_invalid() {
            return None;
        }
        let side = 48i32;
        let dib = Dib::new(side, side).ok();
        let pixels = dib.and_then(|d| {
            let drawn = DrawIconEx(d.dc, 0, 0, info.hIcon, side, side, 0, None, DI_NORMAL).is_ok();
            if !drawn {
                return None;
            }
            let mut bytes = d.bytes().to_vec();
            let all_alpha_zero = bytes.as_chunks::<4>().0.iter().all(|p| p[3] == 0);
            if all_alpha_zero {
                // 非 32bpp 旧式图标：读取 AND 透明蒙版，避免被 premultiply 整图抹成不透明黑方底。
                if let Ok(mask_dib) = Dib::new(side, side)
                    && DrawIconEx(
                        mask_dib.dc,
                        0,
                        0,
                        info.hIcon,
                        side,
                        side,
                        0,
                        None,
                        DI_MASK,
                    )
                    .is_ok()
                {
                    for (px, mp) in bytes
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(mask_dib.bytes().as_chunks::<4>().0.iter())
                    {
                        if mp[0] > 128 && mp[1] > 128 && mp[2] > 128 {
                            *px = [0, 0, 0, 0];
                        } else {
                            px[3] = 255;
                        }
                    }
                } else {
                    premultiply(&mut bytes);
                }
            } else {
                premultiply(&mut bytes);
            }
            Some(Arc::new(Pixels::new(side as u32, side as u32, bytes)))
        });
        let _ = DestroyIcon(info.hIcon);
        pixels
    }
}

const CLASS_CACHE_LIMIT: usize = 128;
static CLASS_CACHE: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Default::default);
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

pub(in crate::files) fn fill_cached(
    items: &[Item],
    visible: &[usize],
    loaded: &mut HashMap<usize, Option<Image>>,
) {
    // 优先命中 L1 扩展名共享图标（对千人大目录和 OneDrive 离线文件零延迟出图）。
    if let Ok(class_cache) = CLASS_CACHE.try_lock() {
        for &i in visible {
            if loaded.contains_key(&i) {
                continue;
            }
            if let Some(key) = class_key(&items[i])
                && let Some(icon) = class_cache.get(&key).and_then(|s| s.get())
            {
                loaded.insert(i, Some(icon.clone()));
            }
        }
    }
    if let Ok(mut cache) = CACHE.try_lock() {
        cache.fill(items, visible, loaded);
    }
}

pub(super) fn load_class(item: &Item) -> Option<Image> {
    let base_key = class_key(item)?;
    // 将 OneDrive 离线占位文件与本地高清文件分槽缓存，避免低清 SHGFI 图标永久锁死同类本地文件。
    let cache_key = if item.offline {
        format!("{base_key}:offline")
    } else {
        base_key.clone()
    };
    let slot = {
        let mut map = CLASS_CACHE.lock().ok()?;
        if map.len() >= CLASS_CACHE_LIMIT && !map.contains_key(&cache_key) {
            map.clear();
        }
        map.entry(cache_key).or_default().clone()
    };
    if let Some(img) = slot.get() {
        return Some(img.clone());
    }
    // 非离线文件仍优先用高清 IShellItemImageFactory（72px）并共享到同类扩展名；
    // 离线文件走 SHGFI_USEFILEATTRIBUTES 绝不触发 OneDrive 云端下载。
    let img = if item.offline {
        extract_class_icon(&base_key)?
    } else {
        extract(item, false).or_else(|| extract_class_icon(&base_key))?
    };
    Some(slot.get_or_init(|| img).clone())
}

pub(super) fn load(item: &Item) -> Option<Image> {
    if class_key(item).is_some() {
        return load_class(item);
    }
    let slot = CACHE.lock().ok()?.reserve(item);
    if let Some(image) = slot.get() {
        return Some(image.clone());
    }
    // 提取放在槽外，低优先级提取尚未完成时，视口线程仍可立即按需加载。
    let image = extract(item, false)?;
    let bytes = image.bytes.len();
    let result = slot.get_or_init(|| image).clone();
    if let Ok(mut cache) = CACHE.lock() {
        cache.note_bytes(&item.path, bytes);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::super::Pixels;
    use super::*;

    fn item(index: usize) -> Item {
        Item {
            path: format!("C:/sample/file-{index}"),
            name: index.to_string(),
            folder: false,
            modified: 1,
            created: 1,
            offline: false,
            size: 8,
            recycled: None,
        }
    }

    #[test]
    fn first_frame_shares_pixels_and_skips_unfinished_or_stale_icons() {
        let mut cache = Cache::default();
        let mut items = [item(1), item(2)];
        let loading = cache.reserve(&items[0]);
        let icon = Arc::new(Pixels::new(1, 1, vec![0; 4]));
        let mut loaded = HashMap::new();
        cache.fill(&items, &[0, 1], &mut loaded);
        assert!(loaded.is_empty());
        let other = cache.reserve(&items[0]);
        assert!(Arc::ptr_eq(&loading, &other));
        loading.get_or_init(|| icon.clone());
        cache.fill(&items, &[0, 1], &mut loaded);
        assert_eq!(loaded.len(), 1);
        assert!(Arc::ptr_eq(loaded[&0].as_ref().unwrap(), &icon));
        loaded.clear();
        items[0].offline = true;
        cache.fill(&items, &[0], &mut loaded);
        assert!(loaded.is_empty());
        items[0].offline = false;
        items[0].modified += 1;
        cache.fill(&items, &[0], &mut loaded);
        assert!(loaded.is_empty());
        assert!(!Arc::ptr_eq(&loading, &cache.reserve(&items[0])));
        assert_eq!(cache.entries.len(), 1);
        items[0].size += 1;
        assert!(cache.touch(&items[0]).is_none());
    }

    #[test]
    fn keeps_recent_items_within_pixel_budget() {
        let mut cache = Cache::with_limit(96);
        for i in 0..96 {
            cache.reserve(&item(i));
        }
        assert!(cache.touch(&item(0)).is_some());
        cache.reserve(&item(96));
        assert_eq!(cache.entries.len(), 96);
        assert!(cache.touch(&item(0)).is_some());
        assert!(cache.touch(&item(1)).is_none());
    }

    #[test]
    fn class_cache_keys_separate_instance_icons_from_shared_extensions() {
        let mut txt = item(0);
        txt.name = "notes.TXT".into();
        assert_eq!(class_key(&txt).as_deref(), Some(".txt"));
        let mut exe = item(1);
        exe.name = "app.exe".into();
        assert_eq!(class_key(&exe), None);
        exe.offline = true;
        assert_eq!(class_key(&exe).as_deref(), Some(".exe"));
        let mut dir = item(2);
        dir.folder = true;
        assert_eq!(class_key(&dir), None);
        dir.offline = true;
        assert_eq!(class_key(&dir).as_deref(), Some("<dir>"));
    }
}
