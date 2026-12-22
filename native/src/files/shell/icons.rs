//! 首屏预取和按需加载共享 Windows 图标像素。Shell 调用始终在工作线程、锁外执行。
use super::{Image, Item, extract};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock},
};

// 96 个最大 72×72 BGRA 图标，像素共不超过 1.9 MiB。预览图与回收站不进缓存。
const LIMIT: usize = 96;
type Slot = Arc<OnceLock<Image>>;

struct Entry {
    path: String,
    modified: u64,
    size: u64,
    folder: bool,
    slot: Slot,
}

impl Entry {
    fn matches(&self, item: &Item) -> bool {
        self.modified == item.modified
            && self.size == item.size
            && self.folder == item.folder
            && self.path == item.path
    }
}

#[derive(Default)]
struct Cache {
    entries: VecDeque<Entry>,
}

impl Cache {
    fn touch(&mut self, item: &Item) -> Option<&Slot> {
        let index = self.entries.iter().position(|e| e.matches(item))?;
        let entry = self.entries.remove(index)?;
        self.entries.push_back(entry);
        Some(&self.entries.back()?.slot)
    }

    fn reserve(&mut self, item: &Item) -> Slot {
        if let Some(slot) = self.touch(item) {
            return slot.clone();
        }
        self.entries.retain(|e| e.path != item.path);
        if self.entries.len() == LIMIT {
            self.entries.pop_front();
        }
        let slot = Slot::default();
        self.entries.push_back(Entry {
            path: item.path.clone(),
            modified: item.modified,
            size: item.size,
            folder: item.folder,
            slot: slot.clone(),
        });
        slot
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

static CACHE: std::sync::LazyLock<Mutex<Cache>> = std::sync::LazyLock::new(Default::default);

pub(in crate::files) fn fill_cached(
    items: &[Item],
    visible: &[usize],
    loaded: &mut HashMap<usize, Option<Image>>,
) {
    if let Ok(mut cache) = CACHE.try_lock() {
        cache.fill(items, visible, loaded);
    }
}

pub(super) fn load(item: &Item) -> Option<Image> {
    let slot = CACHE.lock().ok()?.reserve(item);
    if let Some(image) = slot.get() {
        return Some(image.clone());
    }
    // 提取放在槽外，低优先级提取尚未完成时，视口线程仍可立即按需加载。
    let image = extract(item, false)?;
    Some(slot.get_or_init(|| image).clone())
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
        let icon = Arc::new(Pixels {
            bytes: vec![0; 4],
            w: 1,
            h: 1,
        });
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
        let mut cache = Cache::default();
        for i in 0..LIMIT {
            cache.reserve(&item(i));
        }
        assert!(cache.touch(&item(0)).is_some());
        cache.reserve(&item(LIMIT));
        assert_eq!(cache.entries.len(), LIMIT);
        assert!(cache.touch(&item(0)).is_some());
        assert!(cache.touch(&item(1)).is_none());
    }
}
