//! 更新只接受同架构的正式安装包。网络使用 WinHTTP 系统代理和证书策略。
//! 界面负责定时检查、通知和确认；下载和最终启动均应放到后台调用。
use serde_json::Value;
use std::{
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, TRUST_E_NOSIGNATURE},
        Networking::WinHttp::*,
        Security::{Cryptography::*, WinTrust::*},
        Storage::FileSystem::FILE_SHARE_READ,
    },
    core::{HSTRING, PCWSTR, w},
};

const REPO: &str = "Akiyuki1130/YukiDesk";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

#[derive(Debug, Default)]
struct Transfer {
    cancelled: AtomicBool,
    progress: AtomicU8,
    ready: Mutex<Option<(PathBuf, String)>>,
}

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub notes: String,
    tag: String,
    name: String,
    size: u64,
    digest: Option<String>,
    manifest: Option<String>,
    transfer: Arc<Transfer>,
}

fn version_tuple(text: &str) -> Option<[u32; 4]> {
    let mut out = [0; 4];
    let mut len = 0;
    for (i, v) in text.split('.').enumerate() {
        if !v.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *out.get_mut(i)? = v.parse().ok()?;
        len += 1;
    }
    (len >= 3).then_some(out)
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|x| x.is_ascii_hexdigit())
}

fn checksum(text: &str, name: &str) -> Result<String, String> {
    let mut found = None;
    for raw in text.lines() {
        let Some((hash, file)) = raw
            .trim()
            .trim_start_matches('\u{feff}')
            .split_once([' ', '\t'])
        else {
            continue;
        };
        if !file
            .trim()
            .trim_start_matches('*')
            .eq_ignore_ascii_case(name)
        {
            continue;
        }
        if !valid_hash(hash)
            || found
                .as_ref()
                .is_some_and(|prev: &String| !prev.eq_ignore_ascii_case(hash))
        {
            return Err("安装包的 SHA-256 条目无效或重复冲突".into());
        }
        found = Some(hash.to_ascii_lowercase());
    }
    found.ok_or_else(|| "SHA-256 清单中没有对应的安装包".into())
}

fn select(root: &Value, current: &str, arch: &str) -> Result<Option<Release>, String> {
    if root["prerelease"] != false || root["draft"] != false {
        return Ok(None);
    }
    let tag = root["tag_name"].as_str().ok_or("发行版缺少版本号")?;
    let version = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let Some(num) = version_tuple(version) else {
        return Ok(None);
    };
    if num <= version_tuple(current).ok_or("当前版本号无效")? {
        return Ok(None);
    }
    let assets = root["assets"].as_array().ok_or("发行版缺少资源信息")?;
    let short = format!("{}.{}.{}", num[0], num[1], num[2]);
    let long = format!("{short}.{}", num[3]);
    let find = |name: &str| {
        // 从受限的数字版本和固定名称重建 URL，不把 API 中的任意地址交给下载器。
        let url = format!("https://github.com/{REPO}/releases/download/{tag}/{name}");
        assets
            .iter()
            .find(|a| a["name"] == name && a["browser_download_url"] == url)
    };
    let Some(asset) = [
        format!("YukiDesk-Setup-{arch}-{short}.exe"),
        format!("YukiDesk-Setup-{arch}-{long}.exe"),
        // 旧发行版使用带 native 的名称。
        format!("YukiDesk-Setup-{arch}-native-{long}.exe"),
        format!("YukiDesk-Setup-{arch}-native-{version}.exe"),
    ]
    .iter()
    .find_map(|name| find(name)) else {
        // 仓库还会发布旧版运行时包；它们不属于此更新通道。
        return Ok(None);
    };
    let name = asset["name"].as_str().ok_or("安装包名称无效")?.to_owned();
    let size = asset["size"]
        .as_u64()
        .filter(|n| (1..=536_870_912).contains(n))
        .ok_or("安装包大小无效")?;
    let digest = match asset["digest"].as_str() {
        Some(v) => Some(
            v.strip_prefix("sha256:")
                .filter(|h| valid_hash(h))
                .ok_or("发行版摘要无效")?
                .to_ascii_lowercase(),
        ),
        None => None,
    };
    let manifest = [
        format!("SHA256SUMS-{long}-{arch}.txt"),
        format!("SHA256SUMS-{short}-{arch}.txt"),
        format!("SHA256SUMS-{long}.txt"),
        format!("SHA256SUMS-{short}.txt"),
    ]
    .into_iter()
    .find(|n| find(n).is_some());
    if manifest.is_none() && digest.is_none() {
        return Err("发行版缺少 SHA-256 校验信息".into());
    }
    Ok(Some(Release {
        version: version.to_owned(),
        notes: root["body"].as_str().unwrap_or_default().to_owned(),
        tag: tag.to_owned(),
        name,
        size,
        digest,
        manifest,
        transfer: Arc::default(),
    }))
}

struct Http(*mut c_void);
impl Drop for Http {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}
impl Http {
    fn new(ptr: *mut c_void) -> Result<Self, String> {
        if ptr.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(Self(ptr))
        }
    }
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn get(
    host: PCWSTR,
    path: &str,
    limit: u64,
    cancel: &AtomicBool,
    mut write: impl FnMut(&[u8], u64) -> Result<(), String>,
) -> Result<(), String> {
    let start = Instant::now();
    let timeout = Duration::from_secs(if limit > 2 * 1024 * 1024 { 900 } else { 30 });
    if cancel.load(Relaxed) {
        return Err("下载已取消".into());
    }
    unsafe {
        let agent = HSTRING::from(format!("YukiDesk/{CURRENT}"));
        let session = Http::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 6000, 10000, 10000, 15000).map_err(error)?;
        let conn = Http::new(WinHttpConnect(
            session.0,
            host,
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ))?;
        let path = HSTRING::from(path);
        let req = Http::new(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            &path,
            None,
            None,
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes()),
        )
        .map_err(error)?;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&WINHTTP_DISABLE_COOKIES.to_ne_bytes()),
        )
        .map_err(error)?;
        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(error)?;
        WinHttpReceiveResponse(req.0, null_mut()).map_err(error)?;
        let mut status = 0u32;
        let mut n = 4;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&raw mut status).cast()),
            &mut n,
            null_mut(),
        )
        .map_err(error)?;
        if status != 200 {
            return Err(format!("GitHub 返回 HTTP {status}"));
        }
        let mut total = 0u64;
        let mut buf = vec![0u8; 65536];
        loop {
            if cancel.load(Relaxed) {
                return Err("下载已取消".into());
            }
            if start.elapsed() > timeout {
                return Err("连接 GitHub 超时".into());
            }
            let mut read = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read)
                .map_err(error)?;
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > limit {
                return Err("下载内容超过预期大小".into());
            }
            write(&buf[..read as usize], total)?;
        }
    }
    Ok(())
}

fn text(host: PCWSTR, path: &str, cancel: &AtomicBool) -> Result<String, String> {
    let mut bytes = Vec::new();
    get(host, path, 2 * 1024 * 1024, cancel, |data, _| {
        bytes.extend_from_slice(data);
        Ok(())
    })?;
    String::from_utf8(bytes).map_err(error)
}

pub fn check() -> Result<Option<Release>, String> {
    let json = text(
        w!("api.github.com"),
        &format!("/repos/{REPO}/releases/latest"),
        &AtomicBool::new(false),
    )?;
    select(&serde_json::from_str(&json).map_err(error)?, CURRENT, ARCH)
}

struct Sha256(BCRYPT_HASH_HANDLE);
impl Drop for Sha256 {
    fn drop(&mut self) {
        let _ = unsafe { BCryptDestroyHash(self.0) };
    }
}

fn hash(reader: &mut impl Read) -> Result<String, String> {
    let mut handle = BCRYPT_HASH_HANDLE::default();
    unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, None, None, 0) }
        .ok()
        .map_err(error)?;
    let ctx = Sha256(handle);
    let mut buf = vec![0; 65536];
    loop {
        let n = reader.read(&mut buf).map_err(error)?;
        if n == 0 {
            break;
        }
        unsafe { BCryptHashData(ctx.0, &buf[..n], 0) }
            .ok()
            .map_err(error)?;
    }
    let mut bytes = [0; 32];
    unsafe { BCryptFinishHash(ctx.0, &mut bytes, 0) }
        .ok()
        .map_err(error)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn verify(path: &Path, size: u64, digest: &str) -> Result<File, String> {
    // 校验到创建进程之间保留只读共享句柄，防止替换已验证的文件。
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
        .map_err(error)?;
    if file.metadata().map_err(error)?.len() != size || hash(&mut file)? != digest {
        return Err("安装包大小或 SHA-256 不匹配".into());
    }
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_IGNORE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe { WinVerifyTrustEx(HWND::default(), &mut action, &mut data) };
    // 现有发行包未签名，仍须匹配从官方正式发行版获取的摘要。附带签名时必须通过验证。
    if status != 0 && status != TRUST_E_NOSIGNATURE.0 {
        return Err(format!("安装包签名验证失败（{status:#010x}）"));
    }
    Ok(file)
}

impl Release {
    pub fn cancel(&self) {
        self.transfer.cancelled.store(true, Relaxed);
    }
    pub fn progress(&self) -> u8 {
        self.transfer.progress.load(Relaxed)
    }

    fn path(&self, name: &str) -> String {
        format!("/{REPO}/releases/download/{}/{name}", self.tag)
    }

    fn expected(&self) -> Result<String, String> {
        let Some(name) = &self.manifest else {
            return self
                .digest
                .clone()
                .ok_or_else(|| "缺少 SHA-256 校验信息".into());
        };
        let content = text(w!("github.com"), &self.path(name), &self.transfer.cancelled)?;
        let digest = checksum(&content, &self.name)?;
        if let Some(github) = &self.digest
            && *github != digest
        {
            return Err("GitHub 资源摘要与 SHA-256 清单不一致".into());
        }
        Ok(digest)
    }

    pub fn download(&self) -> Result<PathBuf, String> {
        let transfer = &self.transfer;
        let mut ready = transfer.ready.try_lock().map_err(|_| "更新任务正在进行")?;
        let result = self.prepare(&mut ready);
        transfer.cancelled.store(false, Relaxed);
        result
    }

    fn prepare(&self, ready: &mut Option<(PathBuf, String)>) -> Result<PathBuf, String> {
        let transfer = &self.transfer;
        transfer.progress.store(0, Relaxed);
        let digest = self.expected()?;
        let dir = std::env::temp_dir().join("YukiDeskUpdate");
        fs::create_dir_all(&dir).map_err(error)?;
        let mut random = [0u8; 16];
        unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
            .ok()
            .map_err(error)?;
        let path = dir.join(format!(
            "YukiDesk-Update-{:032x}.exe",
            u128::from_ne_bytes(random)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)
            .map_err(error)?;
        let result = (|| {
            get(
                w!("github.com"),
                &self.path(&self.name),
                self.size,
                &transfer.cancelled,
                |data, total| {
                    file.write_all(data).map_err(error)?;
                    transfer
                        .progress
                        .store((99 * total / self.size) as u8, Relaxed);
                    Ok(())
                },
            )?;
            file.sync_all().map_err(error)?;
            drop(file);
            verify(&path, self.size, &digest)?;
            if transfer.cancelled.load(Relaxed) {
                return Err("下载已取消".into());
            }
            Ok(())
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        if let Some((old, _)) = ready.replace((path.clone(), digest)) {
            let _ = fs::remove_file(old);
        }
        transfer.progress.store(100, Relaxed);
        Ok(path)
    }

    /// 只有安装器成功启动才返回 Ok，调用方随后关闭自己的主窗口。
    pub fn install(&self, path: &Path) -> Result<(), String> {
        let mut ready = self
            .transfer
            .ready
            .try_lock()
            .map_err(|_| "更新任务正在进行")?;
        let Some((expected, digest)) = ready.as_ref() else {
            return Err("请先下载安装包".into());
        };
        if path != expected {
            return Err("请选择本次下载的安装包".into());
        }
        let _guard = verify(path, self.size, digest)?;
        let mut installer = Command::new(path).spawn().map_err(error)?;
        std::thread::sleep(Duration::from_millis(200));
        if installer.try_wait().map_err(error)?.is_some() {
            return Err("安装程序已退出".into());
        }
        *ready = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn mock() -> Value {
        let asset = |name: &str| json!({"name":name,"size":22,"browser_download_url":format!("https://github.com/{REPO}/releases/download/v3.1.0/{name}")});
        json!({"tag_name":"v3.1.0","draft":false,"prerelease":false,"assets":[
            asset("YukiDesk-Setup-x64-full-3.1.0.0.exe"),asset("YukiDesk-Setup-x64-native-3.1.0.0.exe"),
            asset("SHA256SUMS-3.1.0.txt"), asset("YukiDesk-Setup-x64-3.1.0.exe")
        ]})
    }
    #[test]
    fn only_newer_official_packages_with_legacy_name_compatibility() {
        let mut v = mock();
        let r = select(&v, "3.0.9", "x64").unwrap().unwrap();
        assert_eq!(r.name, "YukiDesk-Setup-x64-3.1.0.exe");
        v["assets"].as_array_mut().unwrap().pop();
        assert_eq!(
            select(&v, "3.0.9", "x64").unwrap().unwrap().name,
            "YukiDesk-Setup-x64-native-3.1.0.0.exe"
        );
        let mut previous_runtime = v.clone();
        previous_runtime["assets"].as_array_mut().unwrap().remove(1);
        assert!(select(&previous_runtime, "3.0.0", "x64").unwrap().is_none());
        assert!(select(&v, "3.1.0.0", "x64").unwrap().is_none());
        assert!(select(&v, "3.0.0", "arm64").unwrap().is_none());
        v["prerelease"] = json!(true);
        assert!(select(&v, "3.0.0", "x64").unwrap().is_none());
        v["prerelease"] = json!(false);
        v["draft"] = json!(true);
        assert!(select(&v, "3.0.0", "x64").unwrap().is_none());
        assert!(version_tuple("3.1.1-beta").is_none());
        assert!(version_tuple("3.1.1/asset").is_none());
    }
    #[test]
    fn reject_unbound_assets_and_missing_digest() {
        let mut v = mock();
        v["assets"].as_array_mut().unwrap().pop();
        v["assets"][2]["browser_download_url"] = json!("https://example.org/manifest");
        assert!(select(&v, "3.0.0", "x64").is_err());
        v["assets"][1]["digest"] = json!(format!("sha256:{}", "a".repeat(64)));
        assert!(select(&v, "3.0.0", "x64").unwrap().is_some());
        v["assets"][1]["browser_download_url"] = json!("https://example.org/installer");
        assert!(select(&v, "3.0.0", "x64").unwrap().is_none());
    }
    #[test]
    fn digest_and_manifest_must_be_unambiguous() {
        let digest = hash(&mut &b"abc"[..]).unwrap();
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let text = format!("\u{feff}{digest}  *test.exe\r\n");
        assert_eq!(checksum(&text, "test.exe").unwrap(), digest);
        assert!(checksum(&format!("{text}{}  test.exe", "a".repeat(64)), "test.exe").is_err());
        assert!(checksum(&text, "other.exe").is_err());
    }
    #[test]
    fn cancelled_transfer_never_opens_network() {
        let r = select(&mock(), "3.0.0", "x64").unwrap().unwrap();
        r.clone().cancel();
        assert!(r.download().unwrap_err().contains("取消"));
        assert_eq!(r.progress(), 0);
        assert!(r.install(Path::new("missing")).is_err());
    }
}
