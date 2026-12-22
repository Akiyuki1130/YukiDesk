//! 只有用户主动点击配置才允许联网、打开安装器或请求 UAC。
//! 校验与启动期间始终持有只读共享句柄，避免文件在验证后被替换。
use super::pawn::{Probe, shared_temperature};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::{
            Com::CoCreateGuid,
            SystemInformation::GetSystemDirectoryW,
            Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL},
        },
    },
    core::{HSTRING, PCWSTR, w},
};
const URL: &str =
    "https://github.com/namazso/PawnIO.Setup/releases/latest/download/PawnIO_setup.exe";
const API: &str = "https://api.github.com/repos/namazso/PawnIO.Setup/releases/latest";
const MAX: u64 = 32 * 1024 * 1024;
static INSTALLING: Mutex<()> = Mutex::new(());

pub fn pawn_installed() -> bool {
    std::env::var_os("ProgramFiles")
        .is_some_and(|p| Path::new(&p).join(r"PawnIO\PawnIOLib.dll").is_file())
}

fn system_tool(name: &str) -> Result<Command, String> {
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("无法定位 Windows 系统目录。".into());
    }
    let system = PathBuf::from(OsString::from_wide(&buf[..n]));
    let mut cmd = Command::new(system.join(name));
    cmd.current_dir(system).creation_flags(CREATE_NO_WINDOW.0);
    Ok(cmd)
}
fn curl(size: u64, time: u32) -> Result<Command, String> {
    let mut cmd = system_tool("curl.exe")?;
    cmd.args([
        "--disable",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "8",
        "--max-time",
        &time.to_string(),
        "--max-filesize",
        &size.to_string(),
        "--user-agent",
        "YukiDesk",
    ]);
    Ok(cmd)
}

fn release_url(json: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(json).ok()?;
    value["assets"].as_array()?.iter().find_map(|a| {
        let url = a["browser_download_url"].as_str()?;
        let tag = url
            .strip_prefix("https://github.com/namazso/PawnIO.Setup/releases/download/")?
            .strip_suffix("/PawnIO_setup.exe")?;
        (!tag.is_empty()
            && tag.len() <= 96
            && tag != "."
            && tag != ".."
            && tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b)))
        .then(|| url.to_owned())
    })
}

fn download(target: &Path) -> Result<(), String> {
    // 有些代理无法重定向 latest；优先使用官方 API 返回的已固定版本 URL。
    let versioned = curl(512 * 1024, 7)?
        .arg(API)
        .output()
        .ok()
        .filter(|r| r.status.success())
        .and_then(|r| release_url(&r.stdout));
    for url in versioned.as_deref().into_iter().chain([URL]) {
        if curl(MAX, 30)?
            .arg("--output")
            .arg(target)
            .arg(url)
            .output()
            .is_ok_and(|out| out.status.success())
        {
            return Ok(());
        }
    }
    Err("无法通过 HTTPS 下载 PawnIO。请重试，或选择从 GitHub 下载的官方安装包。".into())
}

struct Temp(PathBuf);
impl Temp {
    fn create() -> Result<Self, String> {
        let id = unsafe { CoCreateGuid() }.map_err(|e| e.to_string())?;
        let dir = std::env::temp_dir().join(format!("YukiDesk-PawnIO-{id:?}"));
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        Ok(Self(dir.join("PawnIO_setup.exe")))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        if let Some(parent) = self.0.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}
fn cache_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join(r"YukiDesk\Downloads\PawnIO_setup.exe"))
}
fn fresh_cache() -> Option<PathBuf> {
    let p = cache_path()?;
    let age = p.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    (age < Duration::from_secs(7 * 86400)).then_some(p)
}
fn copy_to_new(src: &Path, dst: &Path) -> io::Result<()> {
    let input = File::open(src)?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(dst)?;
    io::copy(&mut input.take(MAX + 1), &mut out)?;
    out.sync_all()
}
fn cache_verified(path: &Path) {
    if let Some(dst) = cache_path()
        && let Some(dir) = dst.parent()
        && fs::create_dir_all(dir).is_ok()
    {
        if fresh_cache().is_none() {
            let _ = fs::remove_file(&dst);
        }
        let _ = copy_to_new(path, &dst);
    }
}
fn verify(path: &Path) -> Result<File, String> {
    let guard = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .map_err(|e| e.to_string())?;
    let size = guard.metadata().map_err(|e| e.to_string())?.len();
    if !(100 * 1024..=MAX).contains(&size) {
        return Err("PawnIO 安装包大小异常。".into());
    }
    // 2.4 的兼容路径：显式加载系统模块，始终同时校验信任链与发布者身份。
    const CHECK: &str = r"
        $ErrorActionPreference = 'Stop'
        $ProgressPreference = 'SilentlyContinue'
        Import-Module (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1')
        $s = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $env:YUKIDESK_AUTHENTICODE_FILE
        if ($s.Status -ne 'Valid') {exit 2}
        if ($s.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'namazso.eu') {exit 3}
        exit 0";
    let mut p = system_tool(r"WindowsPowerShell\v1.0\powershell.exe")?
        .env("YUKIDESK_AUTHENTICODE_FILE", path)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-NoLogo",
            "-Command",
            CHECK,
        ])
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        match p.try_wait() {
            Ok(Some(status)) => {
                return match status.code() {
                    Some(0) => Ok(guard),
                    Some(3) => {
                        Err("安装包签名发布者并非 namazso.eu，请选择官方 PawnIO 安装包。".into())
                    }
                    _ => Err("Windows 未能验证 PawnIO 数字签名，已停止安装。".into()),
                };
            }
            Ok(None) if start.elapsed() < Duration::from_secs(35) => {
                thread::sleep(Duration::from_millis(100))
            }
            _ => {
                let _ = p.kill();
                let _ = p.wait();
                return Err("Windows 签名校验超时或不可用。".into());
            }
        }
    }
}

fn elevate(path: &Path, installer: bool) -> Result<(), String> {
    let file = HSTRING::from(path.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if installer {
            PCWSTR::null()
        } else {
            w!("--temperature-session")
        },
        nShow: if installer {
            SW_SHOWNORMAL.0
        } else {
            SW_HIDE.0
        },
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| format!("未能取得管理员授权。{e}"))?;
        if info.hProcess.is_invalid() {
            return Err("无法启动温度组件。".into());
        }
        let mut exit = u32::MAX;
        let done = !installer
            || (WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0
                && GetExitCodeProcess(info.hProcess, &mut exit).is_ok()
                && exit == 0);
        let _ = CloseHandle(info.hProcess);
        if !done {
            return Err("PawnIO 安装未完成。".into());
        }
    }
    Ok(())
}

pub fn configure_pawn(local: Option<&Path>, progress: impl Fn(&str)) -> Result<(), String> {
    let _guard = INSTALLING
        .try_lock()
        .map_err(|_| "另一个窗口正在配置温度组件。")?;
    if !super::cpu_is_amd() {
        return Err("原生 Tctl 监测仅适用于支持的 AMD 处理器。".into());
    }
    if shared_temperature().is_some() || Probe::default().temperature().is_some() {
        return Ok(());
    }
    if !pawn_installed() {
        let temp = Temp::create()?;
        let cache = fresh_cache();
        let selected = local.or(cache.as_deref());
        if let Some(path) = selected {
            copy_to_new(path, &temp.0).map_err(|e| format!("读取安装包失败。{e}"))?;
        } else {
            progress("正在从 GitHub 下载 PawnIO…");
            download(&temp.0)?;
        }
        progress("正在验证数字签名与发布者…");
        let _locked = verify(&temp.0).inspect_err(|_| {
            if local.is_none()
                && let Some(p) = &cache
            {
                let _ = fs::remove_file(p);
            }
        })?;
        if selected.is_none() {
            cache_verified(&temp.0);
        }
        progress("请在 Windows 窗口中完成 PawnIO 安装。");
        elevate(&temp.0, true)?;
        if !pawn_installed() {
            return Err("未检测到 PawnIO，请确认安装已完成。".into());
        }
    }
    if Probe::default().temperature().is_some() || shared_temperature().is_some() {
        return Ok(());
    }
    // 按需授权本次会话。不能把用户可写目录的可执行文件注册为自动提权的登录任务。
    progress("正在为本次会话启用原生温度，请确认 Windows 授权。");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    elevate(&exe, false)?;
    for _ in 0..12 {
        thread::sleep(Duration::from_millis(500));
        if shared_temperature().is_some() {
            return Ok(());
        }
    }
    Err("已安装 PawnIO，暂未收到原生温度读数。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_official_release_asset() {
        let asset = |url: &str| {
            release_url(
                &serde_json::to_vec(&serde_json::json!({"assets":[{"browser_download_url":url}]}))
                    .unwrap(),
            )
        };
        let good =
            "https://github.com/namazso/PawnIO.Setup/releases/download/v2.0.0/PawnIO_setup.exe";
        assert_eq!(asset(good).as_deref(), Some(good));
        for bad in [
            good.replace("https:", "http:"),
            good.replace("github.com", "github.com.example.com"),
            good.replace("v2.0.0", "../other"),
            good.replace(".exe", ".bat"),
        ] {
            assert_eq!(asset(&bad), None);
        }
    }
}
