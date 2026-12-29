//! 模块化与插件化注册底座：提供统一 `BarModule` 抽象与声明式自定义脚本小组件引擎。
//!
//! 用户或第三方插件可在 `PluginSettings.CustomWidgets` 中声明轻量小组件：
//! `[{"Id":"plugin:git","Title":"分支","Command":"git rev-parse --abbrev-ref HEAD","IntervalSec":30,"Zone":0,"Action":"cmd /c ..."}]`
//! 后台线程带超时安全执行，不会阻塞主 UI 线程，结果就绪后通过 `WM_WAKE` 刷新顶栏。
use crate::config::Pref;
use serde_json::Value;
use std::{
    collections::HashMap,
    ffi::OsString,
    io::Read,
    os::windows::{ffi::OsStringExt, io::AsRawHandle, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        SystemInformation::GetSystemDirectoryW,
    },
    UI::WindowsAndMessaging::PostMessageW,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 顶栏可插拔模块抽象，为内置与社区扩展提供一致元数据与状态契约。
#[allow(dead_code)]
pub trait BarModule: Send + Sync {
    fn id(&self) -> &str;
    fn title(&self) -> &str;
    fn default_zone(&self) -> i32;
    fn label(&self) -> String;
    fn action(&self) -> Option<String> {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WidgetSpec {
    pub id: String,
    pub title: String,
    pub command: String,
    pub action: String,
    pub zone: i32,
    pub interval_secs: u64,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct WidgetState {
    pub id: String,
    pub title: String,
    pub text: String,
    pub action: String,
    pub zone: i32,
}

impl BarModule for WidgetState {
    fn id(&self) -> &str {
        &self.id
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn default_zone(&self) -> i32 {
        self.zone
    }
    fn label(&self) -> String {
        if self.text.is_empty() {
            self.title.clone()
        } else {
            self.text.clone()
        }
    }
    fn action(&self) -> Option<String> {
        (!self.action.is_empty()).then(|| self.action.clone())
    }
}

/// 从配置 `PluginSettings.CustomWidgets` 解析声明式自定义小组件列表。
pub fn parse_widgets(s: &Value) -> Vec<WidgetSpec> {
    let Some(arr) = s["PluginSettings"]["CustomWidgets"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(12) {
        let id = item.str("Id").trim();
        let command = item.str("Command").trim();
        if id.is_empty() || command.is_empty() || item["Enabled"] == false {
            continue;
        }
        let full_id = if id.starts_with("plugin:") {
            id.to_owned()
        } else {
            format!("plugin:{id}")
        };
        let title = item.str("Title").trim();
        out.push(WidgetSpec {
            id: full_id,
            title: if title.is_empty() {
                id.to_owned()
            } else {
                title.to_owned()
            },
            command: command.to_owned(),
            action: item.str("Action").trim().to_owned(),
            zone: item.num("Zone").clamp(0, 2),
            interval_secs: (item.num("IntervalSec").max(5) as u64).min(3600),
            enabled: true,
        });
    }
    out
}

/// 后台小组件调度器：零空闲开销（未配置小组件时不启动线程；锁屏/遮挡暂停；硬超时强杀防死锁）。
#[derive(Default)]
pub struct ModuleRegistry {
    specs: Vec<WidgetSpec>,
    outputs: Arc<Mutex<HashMap<String, String>>>,
    ctl: Option<Arc<(Mutex<(bool, bool)>, Condvar)>>, // (stop, paused)
    paused: bool,
    wake: isize,
}

impl Drop for ModuleRegistry {
    fn drop(&mut self) {
        if let Some(ctl) = self.ctl.take() {
            if let Ok(mut g) = ctl.0.lock() {
                g.0 = true;
            }
            ctl.1.notify_all();
        }
    }
}

impl ModuleRegistry {
    pub fn set_wake(&mut self, hwnd: HWND) {
        self.wake = hwnd.0 as isize;
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(ctl) = &self.ctl
            && let Ok(mut g) = ctl.0.lock()
            && g.1 != paused
        {
            g.1 = paused;
            ctl.1.notify_all();
        }
    }

    pub fn configure(&mut self, s: &Value) {
        // 安全闸门：仅当用户本地显式开启 AllowCustomWidgetCommands 时才调度外部脚本命令。
        let next = if s.yes("AllowCustomWidgetCommands") {
            parse_widgets(s)
        } else {
            Vec::new()
        };
        if next == self.specs {
            return;
        }
        if let Some(ctl) = self.ctl.take() {
            let mut g = ctl.0.lock().unwrap_or_else(|e| e.into_inner());
            g.0 = true;
            ctl.1.notify_all();
        }
        self.specs = next;
        // 每代配置使用独立输出映射，彻底隔离仍在退出的旧线程，防止旧结果回写脏数据。
        self.outputs = Arc::new(Mutex::new(HashMap::new()));
        if self.specs.is_empty() {
            return;
        }
        let ctl = Arc::new((Mutex::new((false, self.paused)), Condvar::new()));
        self.ctl = Some(ctl.clone());
        let specs = self.specs.clone();
        let outputs = self.outputs.clone();
        let wake = self.wake;
        let _ = std::thread::Builder::new()
            .name("YukiDesk Plugins".into())
            .spawn(move || {
                let mut due: Vec<Instant> = vec![Instant::now(); specs.len()];
                loop {
                    let wait_for = {
                        let mut g = ctl.0.lock().unwrap_or_else(|e| e.into_inner());
                        while !g.0 && g.1 {
                            g = ctl.1.wait(g).unwrap_or_else(|e| e.into_inner());
                        }
                        if g.0 {
                            break;
                        }
                        let now = Instant::now();
                        let soonest = due.iter().copied().min().unwrap_or(now);
                        soonest.saturating_duration_since(now)
                    };
                    if !wait_for.is_zero() {
                        let g = ctl.0.lock().unwrap_or_else(|e| e.into_inner());
                        let (g, _) = ctl
                            .1
                            .wait_timeout(g, wait_for)
                            .unwrap_or_else(|e| e.into_inner());
                        if g.0 {
                            break;
                        }
                        if g.1 {
                            continue;
                        }
                    }
                    let now = Instant::now();
                    let mut changed = false;
                    for (i, spec) in specs.iter().enumerate() {
                        if ctl.0.lock().unwrap_or_else(|e| e.into_inner()).0
                            || ctl.0.lock().unwrap_or_else(|e| e.into_inner()).1
                        {
                            break;
                        }
                        if now >= due[i] {
                            let val =
                                run_command_line_timeout(&spec.command, Duration::from_secs(4), &ctl);
                            if ctl.0.lock().unwrap_or_else(|e| e.into_inner()).0 {
                                break;
                            }
                            let mut map = outputs.lock().unwrap_or_else(|e| e.into_inner());
                            if map.get(&spec.id).map(String::as_str) != Some(val.as_str()) {
                                map.insert(spec.id.clone(), val);
                                changed = true;
                            }
                            due[i] = Instant::now() + Duration::from_secs(spec.interval_secs);
                        }
                    }
                    if changed && wake != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(wake as _)),
                                crate::WM_WAKE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
            });
    }

    pub fn widgets(&self) -> Vec<WidgetState> {
        if self.specs.is_empty() {
            return Vec::new();
        }
        let map = self.outputs.lock().ok();
        self.specs
            .iter()
            .map(|spec| WidgetState {
                id: spec.id.clone(),
                title: spec.title.clone(),
                text: map
                    .as_ref()
                    .and_then(|m| m.get(&spec.id))
                    .cloned()
                    .unwrap_or_else(|| spec.title.clone()),
                action: spec.action.clone(),
                zone: spec.zone,
            })
            .collect()
    }
}

fn system_exe(name: &str) -> Option<PathBuf> {
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if !(1..=buf.len()).contains(&n) {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..n])).join(name))
}

struct KillJob(HANDLE);
impl KillJob {
    fn new_kill_on_close() -> Option<Self> {
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_err()
            {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }
    fn attach(&self, child: &std::process::Child) {
        unsafe {
            let _ = AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle()));
        }
    }
}
impl Drop for KillJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn run_command_line_timeout(
    cmd: &str,
    timeout: Duration,
    ctl: &Arc<(Mutex<(bool, bool)>, Condvar)>,
) -> String {
    let Some(cmd_exe) = system_exe("cmd.exe") else {
        return String::new();
    };
    let job = KillJob::new_kill_on_close();
    // 使用 /S /C + raw_arg 精确透传带空格/引号的命令，防止 Rust MSVC 参数转义破坏合法命令。
    let Ok(mut child) = Command::new(cmd_exe)
        .raw_arg(format!("/S /C \"{cmd}\""))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        return String::new();
    };
    if let Some(j) = &job {
        j.attach(&child);
    }
    // 异步消耗 stdout（限量 4KB），并通过有界超时通道回传，绝不因孙进程继承管道句柄而永久死锁 join()。
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
    if let Some(mut pipe) = child.stdout.take() {
        let _ = std::thread::Builder::new()
            .name("YukiDesk PluginRead".into())
            .spawn(move || {
                let mut buf = Vec::with_capacity(512);
                let mut chunk = [0u8; 512];
                loop {
                    let Ok(n) = pipe.read(&mut chunk) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 4096 {
                        let take = n.min(4096 - buf.len());
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
                let _ = tx.send(buf);
            });
    } else {
        drop(tx);
    }
    let start = Instant::now();
    let mut timed_out = false;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if start.elapsed() >= timeout || ctl.0.lock().unwrap_or_else(|e| e.into_inner()).0 {
            timed_out = true;
            if let Some(tk) = system_exe("taskkill.exe") {
                let pid = child.id().to_string();
                let _ = Command::new(tk)
                    .args(["/PID", &pid, "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    // 显式关闭 Job 句柄由内核立即清扫整棵进程树与遗留管道写端。
    drop(job);
    if timed_out {
        return String::new();
    }
    let out = rx.recv_timeout(Duration::from_millis(250)).unwrap_or_default();
    let text = String::from_utf8_lossy(&out);
    text.lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(36)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_custom_widgets_and_normalizes_prefix() {
        let cfg = json!({
            "PluginSettings": {
                "CustomWidgets": [
                    {"Id": "hello", "Title": "问候", "Command": "echo hi", "IntervalSec": 1, "Zone": 9},
                    {"Id": "plugin:off", "Command": "echo x", "Enabled": false},
                    {"Id": "", "Command": "echo bad"}
                ]
            }
        });
        let list = parse_widgets(&cfg);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "plugin:hello");
        assert_eq!(list[0].zone, 2);
        assert_eq!(list[0].interval_secs, 5);
    }
}
