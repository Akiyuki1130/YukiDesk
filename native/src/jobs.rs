//! 只在界面线程切换状态。网络、SHA-256、驱动检查、UAC、安装器等待均在后台进行。
use crate::{
    metrics, os,
    updater::{self, Release},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
};

enum UpdateEvent {
    Checked(Result<Option<Release>, String>),
    Downloaded(Result<PathBuf, String>),
    Started(Result<(), String>),
}

enum PawnEvent {
    Progress(String),
    Finished(Result<String, String>),
}

#[derive(Default, PartialEq, Debug)]
enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Cancelling,
    Installing,
}

#[derive(Default)]
pub struct Jobs {
    pub note: String,
    pub status: String,
    phase: Phase,
    next: Option<Instant>,
    automatic: bool,
    release: Option<Release>,
    downloaded: Option<PathBuf>,
    update_rx: Option<Receiver<UpdateEvent>>,
    pawn_rx: Option<Receiver<PawnEvent>>,
    notices: VecDeque<String>,
    exit: bool,
    last_error: Option<String>,
}

fn background<T: Send + 'static>(
    name: &str,
    action: impl FnOnce(Sender<T>) + Send + 'static,
) -> Receiver<T> {
    let (send, recv) = mpsc::channel();
    let _ = thread::Builder::new().name(name.into()).spawn(move || {
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        action(send);
        if initialized {
            unsafe { CoUninitialize() }
        }
    });
    recv
}

fn compact(s: &str) -> String {
    let first = s.lines().next().unwrap_or_default();
    if first.chars().count() > 29 {
        format!("{}…", first.chars().take(28).collect::<String>())
    } else {
        first.to_owned()
    }
}

impl Jobs {
    pub fn should_exit(&self) -> bool {
        self.exit
    }

    fn check(&mut self, automatic: bool) {
        self.phase = Phase::Checking;
        self.automatic = automatic;
        self.note = "正在检查原生版更新…".into();
        self.update_rx = Some(background("YukiDesk Check", |tx| {
            let _ = tx.send(UpdateEvent::Checked(updater::check()));
        }));
        self.next = Some(Instant::now() + Duration::from_secs(24 * 3600));
    }

    fn download(&mut self) {
        let Some(release) = self.release.clone() else {
            return;
        };
        self.phase = Phase::Downloading;
        self.note = format!("正在下载 v{}…", release.version);
        self.update_rx = Some(background("YukiDesk Download", move |tx| {
            let _ = tx.send(UpdateEvent::Downloaded(release.download()));
        }));
    }

    fn install(&mut self) {
        let (Some(release), Some(path)) = (self.release.clone(), self.downloaded.clone()) else {
            return;
        };
        self.phase = Phase::Installing;
        self.note = "正在重新校验并启动安装器…".into();
        self.update_rx = Some(background("YukiDesk Verify", move |tx| {
            let _ = tx.send(UpdateEvent::Started(release.install(&path)));
        }));
    }

    fn update_result(&mut self, result: UpdateEvent, auto_download: bool) {
        self.update_rx = None;
        self.phase = Phase::Idle;
        match result {
            UpdateEvent::Checked(Ok(Some(release))) => {
                self.note = format!("发现 v{}，点击下载", release.version);
                self.release = Some(release);
                if auto_download {
                    self.download();
                    return;
                }
            }
            UpdateEvent::Checked(Ok(None)) => {
                self.note = format!("v{} 已是最新原生版", env!("CARGO_PKG_VERSION"));
                if self.automatic {
                    return;
                }
            }
            UpdateEvent::Checked(Err(e)) => {
                self.note = compact(&format!("检查失败 · {e}"));
                if self.automatic {
                    return;
                }
            }
            UpdateEvent::Downloaded(Ok(path)) => {
                self.downloaded = Some(path);
                self.note = "安装包已校验，点击安装或稍后再试".into();
            }
            UpdateEvent::Downloaded(Err(e)) => {
                self.note = compact(&format!("{e}，点击重试"));
            }
            UpdateEvent::Started(Ok(())) => {
                self.exit = true;
                self.note = "已启动安装器".into();
                self.downloaded = None;
                return;
            }
            UpdateEvent::Started(Err(e)) => {
                self.downloaded = None;
                self.note = compact(&format!("安装未启动 · {e}"));
            }
        }
        self.notices.push_back(self.note.clone());
    }

    fn poll_pawn(&mut self) {
        while let Some(rx) = &self.pawn_rx {
            match rx.try_recv() {
                Ok(PawnEvent::Progress(message)) => self.status = compact(&message),
                Ok(PawnEvent::Finished(result)) => {
                    self.pawn_rx = None;
                    self.status = match result {
                        Ok(message) => message,
                        Err(error) => {
                            self.last_error = Some(error.clone());
                            compact(&error)
                        }
                    };
                    self.notices.push_back(self.status.clone());
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.pawn_rx = None;
                    self.status = "组件检查未完成，请重试".into();
                }
            }
        }
    }

    pub fn poll(&mut self, auto_check: bool, auto_download: bool) -> Option<String> {
        self.poll_pawn();
        let now = Instant::now();
        let due = *self.next.get_or_insert(now + Duration::from_secs(25));
        if let Some(rx) = &self.update_rx {
            match rx.try_recv() {
                Ok(event) => self.update_result(event, auto_download),
                Err(TryRecvError::Empty) => {
                    if self.phase == Phase::Downloading
                        && let Some(r) = &self.release
                    {
                        self.note = match r.progress() {
                            99.. => "正在校验安装包…".into(),
                            percent => format!("正在下载 v{} · {percent}% · 点击取消", r.version),
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.phase = Phase::Idle;
                    self.note = "更新任务未完成，请重试".into();
                    self.update_rx = None;
                }
            }
        } else if auto_check && now >= due && !self.exit && self.downloaded.is_none() {
            self.check(true);
        }
        self.notices.pop_front()
    }

    /// 启动任务后，调用方每次 poll 后也检查 should_exit。
    pub fn update(&mut self, hwnd: HWND) -> bool {
        if self.exit {
            return true;
        }
        if self.phase == Phase::Downloading {
            if let Some(r) = &self.release {
                r.cancel();
                self.phase = Phase::Cancelling;
                self.note = "正在取消下载…".into();
            }
        } else if self.phase == Phase::Idle {
            if let Some(r) = &self.release {
                let ready = self.downloaded.is_some();
                let action = if ready {
                    "安装更新"
                } else {
                    "下载安装包"
                };
                let label = format!("{action} · v{}", r.version);
                let options = if ready {
                    vec![label.as_str(), "查看发行说明", "稍后安装"]
                } else {
                    vec![label.as_str(), "查看发行说明", "重新检查"]
                };
                match os::menu(hwnd, &options) {
                    1 if ready => {
                        if os::confirm(
                            hwnd,
                            &format!("现在安装 v{}？安装器启动后 YukiDesk 将退出。", r.version),
                        ) {
                            self.install();
                        }
                    }
                    1 => self.download(),
                    2 => {
                        let text = if r.notes.is_empty() {
                            "此版本未提供发行说明。".into()
                        } else {
                            r.notes.chars().take(1200).collect::<String>()
                        };
                        os::notice(hwnd, &format!("YukiDesk v{}\n\n{text}", r.version))
                    }
                    3 if !ready => {
                        self.release = None;
                        self.check(false)
                    }
                    _ => (),
                }
            } else {
                self.check(false)
            }
        }
        false
    }

    pub fn pawn(&mut self, hwnd: HWND) {
        if self.pawn_rx.is_some() {
            return;
        }
        let mut items = vec!["检查安装状态", "下载并配置 PawnIO", "选择本地安装包…"];
        if self.last_error.is_some() {
            items.push("查看上次错误")
        }
        let selection = os::menu(hwnd, &items);
        let local = match selection {
            1 | 2 => None,
            3 => {
                let Some(path) = os::select(hwnd, false, false) else {
                    return;
                };
                if !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                {
                    os::notice(hwnd, "请选择官方 PawnIO_setup.exe 安装包。");
                    return;
                }
                Some(path)
            }
            4 => {
                if let Some(e) = &self.last_error {
                    os::notice(hwnd, e)
                }
                return;
            }
            _ => return,
        };
        if selection != 1
            && !os::confirm(
                hwnd,
                "配置 AMD 原生温度监测？如需安装 PawnIO 或启动本次温度读取，Windows 会请求管理员授权。",
            )
        {
            return;
        }
        self.status = "正在检查温度组件…".into();
        self.last_error = None;
        self.pawn_rx = Some(background("YukiDesk PawnIO", move |tx| {
            let result = if selection == 1 {
                Ok(if !metrics::cpu_is_amd() {
                    "此功能仅支持部分 AMD 处理器"
                } else if metrics::pawn_installed() {
                    "已安装 PawnIO · 可配置本次会话"
                } else {
                    "未检测到 PawnIO · 点击配置"
                }
                .to_owned())
            } else {
                metrics::configure_pawn(local.as_deref(), |status| {
                    let _ = tx.send(PawnEvent::Progress(status.into()));
                })
                .map(|_| "原生温度已启用".to_owned())
            };
            let _ = tx.send(PawnEvent::Finished(result));
        }));
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        if self.phase == Phase::Downloading
            && let Some(r) = &self.release
        {
            r.cancel()
        }
        if self.phase != Phase::Installing
            && let Some(path) = self.downloaded.take()
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_check_is_delayed_and_opt_out_prevents_network() {
        let mut jobs = Jobs::default();
        let start = Instant::now();
        assert!(jobs.poll(true, false).is_none());
        assert!(jobs.next.unwrap() >= start + Duration::from_secs(25));
        jobs.next = Some(start);
        assert!(jobs.poll(false, true).is_none());
        assert!(jobs.update_rx.is_none());
    }
    #[test]
    fn only_exit_after_verified_installer_has_started() {
        let mut jobs = Jobs::default();
        jobs.update_result(UpdateEvent::Started(Err("拒绝启动".into())), false);
        assert!(!jobs.should_exit());
        jobs.update_result(UpdateEvent::Started(Ok(())), false);
        assert!(jobs.should_exit());
    }
    #[test]
    fn progress_does_not_mask_final_error() {
        let mut jobs = Jobs::default();
        let (tx, rx) = mpsc::channel();
        jobs.pawn_rx = Some(rx);
        tx.send(PawnEvent::Progress("检查".into())).unwrap();
        tx.send(PawnEvent::Finished(Err("组件异常".repeat(12))))
            .unwrap();
        jobs.poll_pawn();
        assert!(jobs.pawn_rx.is_none());
        assert!(jobs.status.chars().count() <= 29);
        assert_eq!(jobs.last_error, Some("组件异常".repeat(12)));
    }
}
