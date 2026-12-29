//! Drop Shelf 虚拟文件暂存架：
//! 聚合来自不同目录的文件引用而不移动原件，支持一键打开、批量拖出与移除清空。
use crate::{
    config::Pref,
    draw::{Canvas, mix},
};
use serde_json::{Value, json};
use std::path::Path;
use windows::Win32::{
    Foundation::WPARAM,
    UI::WindowsAndMessaging::{
        WM_CANCELMODE, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WM_RBUTTONUP,
    },
};

#[derive(Clone, Debug)]
struct ShelfEntry {
    path: String,
    name: String,
    is_dir: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShelfDown {
    Close,
    CopyAll,
    Clear,
    Row(usize),
}

#[derive(Default)]
pub struct ShelfPanel {
    entries: Vec<ShelfEntry>,
    loaded: bool,
    scroll: usize,
    hover: Option<usize>,
    hover_clear: bool,
    hover_copy_all: bool,
    hover_close: bool,
    down: Option<ShelfDown>,
    copy_status: Option<bool>,
    pub open_request: Option<String>,
    pub copy_all_request: Option<Vec<String>>,
}

fn is_unc(path: &str) -> bool {
    path.starts_with(r"\\") || path.starts_with("//")
}

impl ShelfPanel {
    pub fn items(s: &Value) -> Vec<String> {
        s.items("DropShelfItems")
            .iter()
            .filter_map(Value::as_str)
            // 对 UNC 网络路径跳过主线程同步 exists()，防止断网 SMB 冻结 UI 20~40 秒。
            .filter(|p| !p.is_empty() && (is_unc(p) || Path::new(p).exists()))
            .map(str::to_owned)
            .collect()
    }

    pub fn sync(&mut self, s: &mut Value) -> bool {
        let raw_len = s.items("DropShelfItems").len();
        let kept = Self::items(s);
        let pruned = kept.len() != raw_len;
        if pruned {
            s["DropShelfItems"] = Value::Array(kept.iter().cloned().map(Value::String).collect());
        }
        self.entries = kept
            .into_iter()
            .map(|path| {
                let p = Path::new(&path);
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&path)
                    .to_owned();
                let is_dir = !is_unc(&path) && p.is_dir();
                ShelfEntry { path, name, is_dir }
            })
            .collect();
        self.scroll = self.scroll.min(self.entries.len().saturating_sub(7));
        self.copy_status = None;
        self.loaded = true;
        pruned
    }

    pub fn set_copy_result(&mut self, ok: bool) {
        self.copy_status = Some(ok);
    }

    pub fn add_paths(s: &mut Value, paths: &[String]) {
        let mut cur = Self::items(s);
        for p in paths {
            if !p.is_empty() && !cur.iter().any(|old| old.eq_ignore_ascii_case(p)) {
                cur.push(p.clone());
            }
        }
        cur.truncate(32);
        s["DropShelfItems"] = Value::Array(cur.into_iter().map(Value::String).collect());
    }

    pub fn remove_path(s: &mut Value, target: &str) {
        let cur: Vec<Value> = Self::items(s)
            .into_iter()
            .filter(|p| !p.eq_ignore_ascii_case(target))
            .map(Value::String)
            .collect();
        s["DropShelfItems"] = Value::Array(cur);
    }

    pub fn clear(s: &mut Value) {
        s["DropShelfItems"] = json!([]);
    }

    pub fn draw(&mut self, c: &Canvas, s: &mut Value) -> bool {
        let mut pruned = false;
        if !self.loaded {
            pruned = self.sync(s);
        }
        c.text("暂存架 (Drop Shelf)", 20., 12., 160., 32., 16., c.fg, true);
        if !self.entries.is_empty() {
            c.fill(
                c.w - 186.,
                14.,
                74.,
                26.,
                10.,
                if self.hover_copy_all {
                    mix(c.card, c.accent, 0.24)
                } else {
                    c.card
                },
            );
            let copy_label = match self.copy_status {
                Some(true) => "已复制",
                Some(false) => "复制失败",
                None => "复制全部",
            };
            c.center(
                copy_label,
                c.w - 186.,
                14.,
                74.,
                26.,
                11.5,
                if self.copy_status == Some(false) {
                    0xef4444
                } else {
                    c.accent
                },
                self.copy_status.is_some(),
            );
            c.fill(
                c.w - 106.,
                14.,
                52.,
                26.,
                10.,
                if self.hover_clear {
                    mix(c.card, c.accent, 0.22)
                } else {
                    c.card
                },
            );
            c.center("清空", c.w - 106., 14., 52., 26., 12., c.accent, false);
        }
        c.fill(
            c.w - 46.,
            14.,
            28.,
            26.,
            9.,
            if self.hover_close { c.line } else { c.card },
        );
        c.center("×", c.w - 46., 14., 28., 26., 13., c.sub, false);
        if self.entries.is_empty() {
            c.icon("\u{e8de}", 0., 96., c.w, 42., 30., c.sub);
            c.center(
                "暂存架为空",
                20.,
                144.,
                c.w - 40.,
                24.,
                14.,
                c.fg,
                true,
            );
            c.center(
                "可从小文件夹右键加入，或直接拖入多处文件集中中转",
                20.,
                172.,
                c.w - 40.,
                24.,
                12.,
                c.sub,
                false,
            );
            return pruned;
        }
        for (slot, entry) in self.entries.iter().skip(self.scroll).take(7).enumerate() {
            let idx = self.scroll + slot;
            let y = 52. + slot as f32 * 40.;
            let hot = self.hover == Some(idx);
            c.fill(
                16.,
                y,
                c.w - 32.,
                36.,
                10.,
                if hot {
                    mix(c.card, c.accent, 0.16)
                } else {
                    c.card
                },
            );
            c.icon(
                if entry.is_dir { "\u{e838}" } else { "\u{e8a5}" },
                24.,
                y,
                26.,
                36.,
                15.,
                c.accent,
            );
            c.text(&entry.name, 54., y, c.w - 110., 36., 13., c.fg, false);
            c.center("×", c.w - 46., y, 26., 36., 12., c.sub, false);
        }
        if self.entries.len() > 7 {
            let max_s = (self.entries.len() - 7) as f32;
            let track_h = 276.;
            let thumb_h = (track_h * 7. / self.entries.len() as f32).max(28.);
            let ty = 52. + (track_h - thumb_h) * (self.scroll as f32 / max_s);
            c.fill(c.w - 9., ty, 3.5, thumb_h, 1.75, mix(c.line, c.accent, 0.5));
        }
        c.text(
            &format!(
                "共 {} 项引用（不移动原件 · 滚轮翻看 · 右键或点 × 移除）",
                self.entries.len()
            ),
            20.,
            c.h - 28.,
            c.w - 40.,
            20.,
            11.,
            c.sub,
            false,
        );
        pruned
    }

    pub fn event(&mut self, msg: u32, w: WPARAM, x: f32, y: f32, width: f32, s: &mut Value) -> bool {
        if !self.loaded {
            self.sync(s);
        }
        let copy_all_hit = !self.entries.is_empty()
            && x >= width - 186.
            && x <= width - 112.
            && (14. ..40.).contains(&y);
        let clear_hit = !self.entries.is_empty()
            && x >= width - 106.
            && x <= width - 54.
            && (14. ..40.).contains(&y);
        let close_hit = x >= width - 46. && x <= width - 18. && (14. ..40.).contains(&y);
        let row_hit = if y >= 52. && y < 52. + 7. * 40. && x >= 16. && x <= width - 16. {
            let idx = self.scroll + ((y - 52.) / 40.) as usize;
            (idx < self.entries.len()).then_some(idx)
        } else {
            None
        };
        let cur_target = if close_hit {
            Some(ShelfDown::Close)
        } else if copy_all_hit {
            Some(ShelfDown::CopyAll)
        } else if clear_hit {
            Some(ShelfDown::Clear)
        } else {
            row_hit.map(ShelfDown::Row)
        };
        match msg {
            WM_MOUSEMOVE => {
                self.hover = row_hit;
                self.hover_clear = clear_hit;
                self.hover_copy_all = copy_all_hit;
                self.hover_close = close_hit;
            }
            WM_LBUTTONDOWN => {
                self.down = cur_target;
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                self.down = None;
            }
            WM_MOUSEWHEEL => {
                let delta = (w.0 >> 16) as i16;
                let max_s = self.entries.len().saturating_sub(7);
                if delta < 0 {
                    self.scroll = (self.scroll + 1).min(max_s);
                } else {
                    self.scroll = self.scroll.saturating_sub(1);
                }
            }
            WM_LBUTTONUP => {
                let pressed = self.down.take();
                if pressed.is_none() || pressed != cur_target {
                    return false;
                }
                if close_hit {
                    return true;
                } else if copy_all_hit {
                    self.copy_all_request =
                        Some(self.entries.iter().map(|e| e.path.clone()).collect());
                } else if clear_hit {
                    Self::clear(s);
                    self.sync(s);
                } else if let Some(i) = row_hit {
                    if x >= width - 50. {
                        if let Some(entry) = self.entries.get(i).cloned() {
                            Self::remove_path(s, &entry.path);
                            self.sync(s);
                        }
                    } else if let Some(entry) = self.entries.get(i) {
                        self.open_request = Some(entry.path.clone());
                        return true;
                    }
                }
            }
            WM_RBUTTONUP => {
                if let Some(i) = row_hit
                    && let Some(entry) = self.entries.get(i).cloned()
                {
                    Self::remove_path(s, &entry.path);
                    self.sync(s);
                }
            }
            _ => {}
        }
        false
    }
}
