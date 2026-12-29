//! 只有用户主动点击配置才允许联网、打开安装器或请求 UAC。
//! 校验与启动期间始终持有只读共享句柄，避免文件在验证后被替换。
use super::pawn::{Probe, shared_temperature};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0},
        Security::{
            Cryptography::{
                CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO_PARAM,
                CRYPT_INTEGER_BLOB, CertCloseStore, CertFindCertificateInStore,
                CertFreeCertificateContext, CertGetNameStringW, CryptMsgClose,
                CryptMsgGetParam, CryptQueryObject, HCERTSTORE, PKCS_7_ASN_ENCODING,
                X509_ASN_ENCODING, CERT_FIND_SUBJECT_CERT, CERT_INFO,
            },
            WinTrust::{
                WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
                WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_WHOLECHAIN,
                WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WinVerifyTrust,
            },
        },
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
fn read_signer_simple_name(path_wide: &[u16]) -> Option<String> {
    use std::ptr::null_mut;
    unsafe {
        let mut store = HCERTSTORE::default();
        let mut msg: *mut std::ffi::c_void = null_mut();
        if CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            path_wide.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            None,
            None,
            None,
            Some(&mut store),
            Some(&mut msg),
            None,
        )
        .is_err()
        {
            return None;
        }
        let result = (|| -> Option<String> {
            let mut signer_len = 0u32;
            CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, None, &mut signer_len).ok()?;
            if signer_len == 0 || signer_len > 65536 {
                return None;
            }
            let mut signer_buf = vec![0u8; signer_len as usize];
            CryptMsgGetParam(
                msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                Some(signer_buf.as_mut_ptr().cast()),
                &mut signer_len,
            )
            .ok()?;
            let signer = &*(signer_buf.as_ptr().cast::<windows::Win32::Security::Cryptography::CMSG_SIGNER_INFO>());
            let cert_info = CERT_INFO {
                Issuer: CRYPT_INTEGER_BLOB {
                    cbData: signer.Issuer.cbData,
                    pbData: signer.Issuer.pbData,
                },
                SerialNumber: CRYPT_INTEGER_BLOB {
                    cbData: signer.SerialNumber.cbData,
                    pbData: signer.SerialNumber.pbData,
                },
                ..Default::default()
            };
            let cert = CertFindCertificateInStore(
                store,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                CERT_FIND_SUBJECT_CERT,
                Some((&raw const cert_info).cast()),
                None,
            );
            if cert.is_null() {
                return None;
            }
            let mut name_buf = [0u16; 256];
            let chars = CertGetNameStringW(
                cert,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                None,
                Some(&mut name_buf),
            ) as usize;
            let _ = CertFreeCertificateContext(Some(cert));
            if chars <= 1 {
                return None;
            }
            Some(String::from_utf16_lossy(&name_buf[..(chars - 1).min(name_buf.len())]))
        })();
        let _ = CryptMsgClose(Some(msg));
        let _ = CertCloseStore(Some(store), 0);
        result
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
    // 进程内原生 WinVerifyTrust + CryptQueryObject 签名链与发布者校验，
    // 零 PowerShell 依赖，彻底兼容 WDAC/AppLocker 受限语言模式 (CLM)。
    let path_wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path_wide.as_ptr()),
        hFile: HANDLE(guard.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe { WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        let _ = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
    }
    if status != 0 {
        return Err("Windows 未能验证 PawnIO 数字签名，已停止安装。".into());
    }
    let Some(signer) = read_signer_simple_name(&path_wide) else {
        return Err("无法读取 PawnIO 安装包签名发布者信息，已停止安装。".into());
    };
    if !signer.eq_ignore_ascii_case("namazso.eu") {
        return Err("安装包签名发布者并非 namazso.eu，请选择官方 PawnIO 安装包。".into());
    }
    Ok(guard)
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
