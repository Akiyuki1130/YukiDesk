//! 打开文件或程序不占用界面线程。每次调用使用短生命周期的 Shell 工作线程。
use super::*;
use std::sync::mpsc::TryRecvError;

const MAX_OPEN_TASKS: usize = 16;

struct Task {
    target: String,
    remember: bool,
    result: Receiver<Result<(), String>>,
}

#[derive(Default)]
pub struct Launches(Vec<Task>);

impl Launches {
    fn start(
        &mut self,
        target: String,
        remember: bool,
        wake: HWND,
        execute: impl FnOnce(&str) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        if self.0.len() >= MAX_OPEN_TASKS {
            return Err("正在打开多个项目，请稍后重试。".into());
        }
        let (send, result) = mpsc::channel();
        let path = target.clone();
        let wake_raw = wake.0 as isize;
        std::thread::Builder::new()
            .name("YukiDesk Open".into())
            .spawn(move || {
                let _ = send.send(execute(&path));
                if wake_raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(wake_raw as _)),
                            WM_WAKE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            })
            .map_err(|e| format!("无法启动打开任务。{e}"))?;
        self.0.push(Task {
            target,
            remember,
            result,
        });
        Ok(())
    }

    fn finished(&mut self) -> Vec<(String, bool, Result<(), String>)> {
        let mut finished = Vec::new();
        self.0.retain_mut(|task| {
            let result = match task.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => Err("打开任务异常结束。".into()),
            };
            finished.push((std::mem::take(&mut task.target), task.remember, result));
            false
        });
        finished
    }

    pub fn pending(&self) -> bool {
        !self.0.is_empty()
    }
}

fn shell_open(target: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    let target = HSTRING::from(target);
    unsafe {
        OleInitialize(None).map_err(|e| e.to_string())?;
        let mut request = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(target.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let result = ShellExecuteExW(&mut request);
        OleUninitialize();
        result.map_err(|e| e.to_string())
    }
}

impl App {
    pub(super) fn open_target(&mut self, target: String, remember: bool) -> bool {
        if target.is_empty() {
            return false;
        }
        self.poll_launches();
        match self.launches.start(target, remember, self.bar, shell_open) {
            Ok(()) => {
                self.schedule();
                true
            }
            Err(e) => {
                self.launch_notice(&e);
                false
            }
        }
    }

    fn launch_notice(&self, message: &str) {
        if !self.store.isolated {
            os::tray(self.bar, self.icon, NIM_MODIFY, message);
        }
    }

    pub(super) fn poll_launches(&mut self) {
        for (target, remember, result) in self.launches.finished() {
            match result {
                Ok(()) if remember && self.store.s.yes("TrackRecentDesktopTargets") => {
                    let mut recent = vec![json!(target)];
                    recent.extend(
                        self.store
                            .s
                            .items("RecentDesktopTargets")
                            .iter()
                            .filter(|value| {
                                value.as_str().is_none_or(|p| {
                                    if std::path::Path::new(&target).is_absolute() {
                                        !p.eq_ignore_ascii_case(&target)
                                    } else {
                                        p != target
                                    }
                                })
                            })
                            .take(19)
                            .cloned(),
                    );
                    self.store.s["RecentDesktopTargets"] = Value::Array(recent);
                    self.s["RecentDesktopTargets"] = self.store.s["RecentDesktopTargets"].clone();
                    self.save_later = true;
                    self.dirty = true;
                }
                Ok(()) => {}
                Err(e) => {
                    log(format!("打开项目失败 [{target}]: {e}"));
                    let label = std::path::Path::new(&target)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(&target);
                    let label: String = label.chars().take(72).collect();
                    self.launch_notice(&format!("无法打开「{label}」。请检查文件路径或默认应用。"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_reports_a_missing_target_to_the_background_caller() {
        let path = std::env::temp_dir().join(format!(
            "YukiDesk-missing-{}-{}.exe",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        assert!(shell_open(path.to_str().unwrap()).is_err());
    }

    #[test]
    fn a_slow_open_does_not_block_polling_or_another_open() {
        let mut launches = Launches::default();
        let (release, wait) = mpsc::channel();
        launches
            .start("slow".into(), true, HWND::default(), move |_| {
                wait.recv_timeout(Duration::from_secs(5))
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(launches.finished().is_empty());
        launches
            .start("fast".into(), false, HWND::default(), |_| Ok(()))
            .unwrap();
        let done = |launches: &mut Launches| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(task) = launches.finished().pop() {
                    return task;
                }
                assert!(Instant::now() < deadline, "open did not complete");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(done(&mut launches), ("fast".into(), false, Ok(())));
        assert!(launches.pending());
        release.send(()).unwrap();
        assert_eq!(done(&mut launches), ("slow".into(), true, Ok(())));
        assert!(!launches.pending());
    }
}
