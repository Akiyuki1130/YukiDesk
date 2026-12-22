//! 顶栏就绪后短时预取。只保留最新计划，不创建常驻线程或给每个目录单独开线程。
use super::{Item, image};
use crate::files::{PRELOAD_SCAN, panel::FirstView};
use serde_json::Value;
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path, Prefix},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW,
        },
        System::{
            Ole::{OleInitialize, OleUninitialize},
            Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
                THREAD_PRIORITY_BELOW_NORMAL,
            },
        },
    },
    core::HSTRING,
};

const FOLDERS: usize = 12;
const BUDGET: usize = 64;
const DELAY: Duration = Duration::from_millis(160);
const PAUSE: Duration = Duration::from_millis(14);

type Plan = Vec<(String, FirstView)>;

#[derive(Default)]
pub struct Preloader {
    pending: Option<(Instant, Plan)>,
    worker: Option<(JoinHandle<()>, Arc<AtomicBool>)>,
}

impl Preloader {
    pub fn cancel(&mut self) {
        self.pending = None;
        if let Some((_, stop)) = &self.worker {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn request(&mut self, paths: &[String], settings: &Value, available: f32) {
        self.cancel();
        let plan: Plan = paths
            .iter()
            .filter(|path| disk_letter(Path::new(path)).is_some())
            .take(FOLDERS)
            .map(|path| (path.clone(), FirstView::new(path, settings, available)))
            .collect();
        if !plan.is_empty() {
            self.pending = Some((Instant::now() + DELAY, plan));
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn poll(&mut self, now: Instant) {
        if let Some((handle, _)) = &self.worker {
            if !handle.is_finished() {
                return;
            }
            self.worker = None;
        }
        if self.pending.as_ref().is_none_or(|(at, _)| now < *at) {
            return;
        }
        let Some((_, plan)) = self.pending.take() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        if let Ok(handle) = thread::Builder::new()
            .name("YukiDesk.IconPreload".into())
            .spawn(move || {
                unsafe {
                    if SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN).is_err()
                    {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    }
                    if OleInitialize(None).is_err() {
                        return;
                    }
                }
                warm(plan, &cancelled);
                unsafe {
                    OleUninitialize();
                }
            })
        {
            self.worker = Some((handle, stop));
        }
    }

    #[cfg(test)]
    pub(crate) fn running(&self) -> bool {
        self.worker.is_some()
    }
}

impl Drop for Preloader {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn disk_letter(path: &Path) -> Option<u8> {
    if path.is_absolute()
        && let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::Disk(letter) = prefix.kind()
    {
        return Some(letter);
    }
    None
}

// 盘符也可能是映射的网络驱动器。逐级确认父目录，避免跟随联接进入远端文件夹。
fn local_folder(path: &Path) -> bool {
    let Some(letter) = disk_letter(path) else {
        return false;
    };
    const DRIVE_FIXED: u32 = 3;
    let root = HSTRING::from(format!("{}:\\", letter as char));
    if unsafe { GetDriveTypeW(&root) } != DRIVE_FIXED {
        return false;
    }
    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        current.push(component);
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        if !matches!(component, Component::Normal(_))
            || !fs::symlink_metadata(&current).is_ok_and(|m| {
                m.is_dir()
                    && m.file_attributes()
                        & (FILE_ATTRIBUTE_REPARSE_POINT.0
                            | FILE_ATTRIBUTE_OFFLINE.0
                            | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
                            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0)
                        == 0
            })
        {
            return false;
        }
    }
    true
}

fn warm(plan: Plan, stop: &AtomicBool) {
    let mut tiers = [Vec::new(), Vec::new()];
    for (path, view) in plan {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if !local_folder(Path::new(&path)) {
            continue;
        }
        let Ok(entries) = fs::read_dir(path) else {
            continue;
        };
        let items: Vec<_> = entries
            .take(PRELOAD_SCAN)
            .take_while(|_| !stop.load(Ordering::Relaxed))
            .filter_map(|entry| Item::from_entry(entry.ok()?, true))
            .collect();
        let pages = view.indices(&items);
        let mut items = items.into_iter().map(Some).collect::<Vec<_>>();
        for (queues, indices) in tiers.iter_mut().zip(pages) {
            if !indices.is_empty() {
                queues.push(
                    indices
                        .into_iter()
                        .rev()
                        .filter_map(|i| items[i].take())
                        .collect(),
                );
            }
        }
    }
    // 各文件夹轮流取一项。所有首屏就绪后，才用剩余额度准备滚动时露出的下一屏。
    let mut retry = Vec::new();
    visit(&mut tiers, |item| {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        if image(&item, false).is_none() && retry.len() < 4 {
            retry.push(item);
        }
        thread::sleep(PAUSE);
        true
    });
    // Windows 首次初始化图标处理程序时可能暂时失败。仅在队列末尾补试一次。
    for item in retry {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        thread::sleep(Duration::from_millis(35));
        if !stop.load(Ordering::Relaxed) {
            let _ = image(&item, false);
        }
    }
}

fn visit<T>(tiers: &mut [Vec<Vec<T>>], mut next: impl FnMut(T) -> bool) {
    let mut remaining = BUDGET;
    for queues in tiers {
        while queues.iter().any(|q| !q.is_empty()) {
            for queue in &mut *queues {
                if let Some(item) = queue.pop() {
                    remaining -= 1;
                    if !next(item) || remaining == 0 {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn startup_limits_work_and_distributes_it_between_folders() {
        let mut queues = [vec![vec![1; 3], vec![2; 4], vec![3; 2]], vec![vec![4; 100]]];
        let mut seen = Vec::new();
        visit(&mut queues, |v| {
            seen.push(v);
            true
        });
        assert_eq!(&seen[..10], &[1, 2, 3, 1, 2, 3, 1, 2, 2, 4]);
        assert_eq!(seen.len(), BUDGET);
        let mut count = 0;
        visit(&mut queues, |_| {
            count += 1;
            false
        });
        assert_eq!(count, 1);
    }

    #[test]
    fn coalesces_and_cancels_startup_without_touching_remote_paths() {
        let mut p = Preloader::default();
        let s = json!({});
        p.request(
            &[
                r"\\host\share".into(),
                r"C:relative".into(),
                crate::files::BIN.into(),
            ],
            &s,
            1080.,
        );
        assert!(!p.pending());
        p.request(&[r"C:\folder".into()], &s, 1080.);
        p.request(&[r"D:\another".into()], &s, 1080.);
        assert_eq!(p.pending.as_ref().unwrap().1[0].0, r"D:\another");
        p.poll(Instant::now() - DELAY);
        assert!(!p.running());
        p.cancel();
        assert!(!p.pending());
    }
}
