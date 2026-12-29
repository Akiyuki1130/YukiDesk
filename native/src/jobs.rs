//! 只在界面线程切换状态。网络、SHA-256、驱动检查、UAC、安装器等待均在后台进行。
use crate::{
    metrics, os,
    settings::Picker,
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
    pub beta: bool,
    pub portable: bool,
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
        let beta = self.beta;
        self.note = if beta {
            "正在检查 Beta / 正式更新…".into()
        } else {
            "正在检查更新…".into()
        };
        self.update_rx = Some(background("YukiDesk Check", move |tx| {
            let _ = tx.send(UpdateEvent::Checked(updater::check_with_channel(beta)));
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
        let was_cancelling = self.phase == Phase::Cancelling;
        self.update_rx = None;
        self.phase = Phase::Idle;
        match result {
            UpdateEvent::Checked(Ok(Some(release))) => {
                self.note = if self.portable {
                    format!("发现 v{}，请前往 GitHub 下载便携版", release.version)
                } else {
                    format!("发现 v{}，点击下载", release.version)
                };
                self.release = Some(release);
                if auto_download && !self.portable {
                    self.download();
                    return;
                }
            }
            UpdateEvent::Checked(Ok(None)) => {
                self.release = None;
                if let Some(p) = self.downloaded.take() {
                    let _ = std::fs::remove_file(p);
                }
                self.note = format!("v{} 已是最新版本", env!("CARGO_PKG_VERSION"));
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
                if was_cancelling {
                    let _ = std::fs::remove_file(path);
                    self.note = "下载已取消，点击重试".into();
                } else {
                    self.downloaded = Some(path);
                    self.note = "安装包已校验，点击安装或稍后再试".into();
                }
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
                if let Some(p) = self.downloaded.take() {
                    let _ = std::fs::remove_file(p);
                }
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

    pub fn picker(&self, id: &str) -> Option<Picker> {
        match id {
            "pawn" if self.pawn_rx.is_none() => {
                let mut p = Picker::new(id, "原生 CPU 温度");
                p.add(
                    "check",
                    "检查安装状态",
                    "检测 AMD 处理器和 PawnIO 组件",
                    false,
                );
                p.add(
                    "download",
                    "下载并配置 PawnIO",
                    "安装前核验数字签名，配置时可能需要管理员权限",
                    false,
                );
                p.add(
                    "local",
                    "选择本地安装包",
                    "使用已下载的 PawnIO_setup.exe",
                    false,
                );
                if let Some(error) = &self.last_error {
                    p.add("error", "查看上次错误", compact(error), false);
                }
                Some(p)
            }
            "update" if !self.exit && self.phase == Phase::Idle => {
                let r = self.release.as_ref()?;
                let mut p = Picker::new(id, &format!("YukiDesk v{}", r.version));
                let action = |name: &str| format!("{name}:{}", r.version);
                if self.portable {
                    p.add(
                        action("releases"),
                        "前往 GitHub 下载便携包",
                        "便携模式不运行安装程序，避免覆盖本机数据目录",
                        false,
                    );
                } else if self.downloaded.is_some() {
                    p.add(
                        action("install"),
                        "安装更新",
                        "确认后重新校验安装包，启动安装程序时退出 YukiDesk",
                        false,
                    );
                } else {
                    p.add(
                        action("download"),
                        "下载安装包",
                        "下载完成后自动校验",
                        false,
                    );
                }
                p.add(action("notes"), "查看发行说明", "查看此版本的改动", false);
                if !self.portable && self.downloaded.is_some() {
                    p.add(action("later"), "稍后安装", "保留已下载的安装包", false);
                } else {
                    p.add(action("check"), "重新检查", "再次检查可用的正式版本", false);
                }
                Some(p)
            }
            _ => None,
        }
    }

    /// 启动任务后，调用方每次 poll 后也检查 should_exit。
    pub fn update(&mut self, hwnd: HWND, choice: Option<&str>) -> bool {
        if self.exit {
            return true;
        }
        if self.phase == Phase::Downloading && choice.is_none() {
            if let Some(r) = &self.release {
                r.cancel();
                self.phase = Phase::Cancelling;
                self.note = "正在取消下载…".into();
            }
        } else if self.phase == Phase::Idle {
            if let Some(r) = &self.release {
                // 选择页停留期间可能已完成自动检查或下载，旧选项不能触发新任务。
                let Some((action, version)) = choice.and_then(|v| v.split_once(':')) else {
                    return false;
                };
                if version != r.version {
                    return false;
                }
                let ready = self.downloaded.is_some();
                match action {
                    "releases" => {
                        os::open("https://github.com/Akiyuki1130/YukiDesk/releases/latest");
                    }
                    "install" if ready && !self.portable => {
                        if os::confirm(
                            hwnd,
                            &format!("现在安装 v{}？安装器启动后 YukiDesk 将退出。", r.version),
                        ) {
                            self.install();
                        }
                    }
                    "download" if !ready && !self.portable => self.download(),
                    "notes" => {
                        let text = if r.notes.is_empty() {
                            "此版本未提供发行说明。".into()
                        } else {
                            r.notes.chars().take(1200).collect::<String>()
                        };
                        os::notice(hwnd, &format!("YukiDesk v{}\n\n{text}", r.version))
                    }
                    "check" if !ready => {
                        self.release = None;
                        self.check(false)
                    }
                    _ => (),
                }
            } else if choice.is_none() {
                self.check(false)
            }
        }
        false
    }

    pub fn pawn(&mut self, hwnd: HWND, choice: Option<&str>) {
        if self.pawn_rx.is_some() {
            return;
        }
        let check_only = choice == Some("check");
        let local = match choice {
            Some("check" | "download") => None,
            Some("local") => {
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
            Some("error") => {
                if let Some(e) = &self.last_error {
                    os::notice(hwnd, e)
                }
                return;
            }
            _ => return,
        };
        if !check_only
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
            let result = if check_only {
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
    fn stale_update_choices_do_not_start_a_new_check() {
        let mut jobs = Jobs::default();
        assert!(jobs.picker("update").is_none());
        assert!(!jobs.update(HWND::default(), Some("download:3.1.0")));
        assert_eq!(jobs.phase, Phase::Idle);
        assert!(jobs.update_rx.is_none());
    }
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
        assert_eq!(jobs.picker("pawn").unwrap().items.len(), 3);
        let (tx, rx) = mpsc::channel();
        jobs.pawn_rx = Some(rx);
        assert!(jobs.picker("pawn").is_none());
        tx.send(PawnEvent::Progress("检查".into())).unwrap();
        tx.send(PawnEvent::Finished(Err("组件异常".repeat(12))))
            .unwrap();
        jobs.poll_pawn();
        assert!(jobs.pawn_rx.is_none());
        assert!(jobs.status.chars().count() <= 29);
        assert_eq!(jobs.last_error, Some("组件异常".repeat(12)));
        assert_eq!(
            jobs.picker("pawn").unwrap().items.last().unwrap().value,
            "error"
        );
    }
    #[test]
    fn portable_mode_never_auto_downloads_or_installs_setup_exe() {
        let mut jobs = Jobs::default();
        jobs.portable = true;
        let rel = serde_json::json!({
            "tag_name": "v9.9.9",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "YukiDesk-Setup-x64-9.9.9.exe", "size": 100, "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "browser_download_url": "https://github.com/Akiyuki1130/YukiDesk/releases/download/v9.9.9/YukiDesk-Setup-x64-9.9.9.exe"}
            ]
        });
        let parsed = updater::select(&rel, "3.1.3", "x64").unwrap().unwrap();
        jobs.update_result(UpdateEvent::Checked(Ok(Some(parsed))), true);
        assert_eq!(jobs.phase, Phase::Idle, "便携版不应触发自动下载安装程序");
        let picker = jobs.picker("update").unwrap();
        assert_eq!(picker.items[0].value, "releases:9.9.9");
    }
}
