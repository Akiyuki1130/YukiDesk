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
    is_prerelease: bool,
    tag: String,
    name: String,
    size: u64,
    digest: Option<String>,
    manifest: Option<String>,
    transfer: Arc<Transfer>,
}

impl Release {
    fn semver_key(&self) -> Option<([u32; 4], Option<&str>)> {
        let (num, pre) = parse_semver(&self.version)?;
        Some((num, pre.or_else(|| self.is_prerelease.then_some("pre"))))
    }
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

/// 严格校验 SemVer 预发布后缀，禁止斜杠、`..`、空白或空段，杜绝 URL 路径穿越。
fn valid_prerelease(pre: &str) -> bool {
    !pre.is_empty()
        && pre.len() <= 48
        && !pre.contains("..")
        && pre.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// SemVer 预发布标识符比较（`beta.1 < beta.2 < rc.1`）。
fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn parse_semver(raw: &str) -> Option<([u32; 4], Option<&str>)> {
    let (core, pre) = match raw.split_once('-') {
        Some((c, p)) => {
            if !valid_prerelease(p) {
                return None;
            }
            (c, Some(p))
        }
        None => (raw, None),
    };
    Some((version_tuple(core)?, pre))
}

fn cmp_semver(a: ([u32; 4], Option<&str>), b: ([u32; 4], Option<&str>)) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match a.0.cmp(&b.0) {
        Ordering::Equal => match (a.1, b.1) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(pa), Some(pb)) => cmp_prerelease(pa, pb),
        },
        other => other,
    }
}

#[cfg(test)]
pub(crate) fn select(root: &Value, current: &str, arch: &str) -> Result<Option<Release>, String> {
    select_with_beta(root, current, arch, false)
}

fn select_with_beta(
    root: &Value,
    current: &str,
    arch: &str,
    allow_prerelease: bool,
) -> Result<Option<Release>, String> {
    if root["draft"] != false || (!allow_prerelease && root["prerelease"] != false) {
        return Ok(None);
    }
    let tag = root["tag_name"].as_str().ok_or("发行版缺少版本号")?;
    let raw_version = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let Some((num, tgt_pre_str)) = parse_semver(raw_version) else {
        return Ok(None);
    };
    let (cur_num, cur_pre_str) = parse_semver(current).ok_or("当前版本号无效")?;
    let tgt_pre = tgt_pre_str.or_else(|| (root["prerelease"] == true).then_some("pre"));
    if cmp_semver((num, tgt_pre), (cur_num, cur_pre_str)) != std::cmp::Ordering::Greater {
        return Ok(None);
    }
    let assets = root["assets"].as_array().ok_or("发行版缺少资源信息")?;
    let short = format!("{}.{}.{}", num[0], num[1], num[2]);
    let long = format!("{short}.{}", num[3]);
    let version = raw_version.split('-').next().unwrap_or(raw_version);
    let find = |name: &str| {
        // 从严格受限的版本号和固定名称重建 URL，绝不把 API 中任意地址交给下载器。
        let url = format!("https://github.com/{REPO}/releases/download/{tag}/{name}");
        assets
            .iter()
            .find(|a| a["name"] == name && a["browser_download_url"] == url)
    };
    let Some(asset) = [
        format!("YukiDesk-Setup-{arch}-{raw_version}.exe"),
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
        format!("SHA256SUMS-{raw_version}-{arch}.txt"),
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
    let display_ver = if tgt_pre_str.is_some() {
        raw_version.to_owned()
    } else {
        version.to_owned()
    };
    Ok(Some(Release {
        version: display_ver,
        notes: root["body"].as_str().unwrap_or_default().to_owned(),
        is_prerelease: root["prerelease"] == true,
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

fn get_range(
    host: PCWSTR,
    path: &str,
    limit: u64,
    resume_from: u64,
    cancel: &AtomicBool,
    mut write: impl FnMut(&[u8], u64, bool) -> Result<(), String>,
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
        let headers: Option<Vec<u16>> = (resume_from > 0).then(|| {
            format!("Range: bytes={resume_from}-\r\n")
                .encode_utf16()
                .collect()
        });
        WinHttpSendRequest(req.0, headers.as_deref(), None, 0, 0, 0).map_err(error)?;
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
        let resumed = status == 206 && resume_from > 0;
        if resumed {
            // 校验 Content-Range 起始偏移严格等于 resume_from，避免异常服务端错位续传浪费整包流量。
            let mut cr_buf = [0u16; 128];
            let mut cr_bytes = (cr_buf.len() * 2) as u32;
            let expected_prefix = format!("bytes {resume_from}-");
            let range_ok = WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_RANGE,
                None,
                Some(cr_buf.as_mut_ptr().cast()),
                &mut cr_bytes,
                null_mut(),
            )
            .is_ok()
                && String::from_utf16_lossy(&cr_buf[..(cr_bytes as usize / 2).min(cr_buf.len())])
                    .trim_matches('\0')
                    .to_ascii_lowercase()
                    .starts_with(&expected_prefix);
            if !range_ok {
                return Err("RANGE_416".into());
            }
        }
        if status == 416 && resume_from > 0 {
            return Err("RANGE_416".into());
        }
        if status != 200 && !resumed {
            return Err(format!("GitHub 返回 HTTP {status}"));
        }
        let mut total = if resumed { resume_from } else { 0u64 };
        let mut buf = vec![0u8; 65536];
        let mut first_chunk = true;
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
            write(&buf[..read as usize], total, first_chunk && !resumed)?;
            first_chunk = false;
        }
    }
    Ok(())
}

fn get(
    host: PCWSTR,
    path: &str,
    limit: u64,
    cancel: &AtomicBool,
    mut write: impl FnMut(&[u8], u64) -> Result<(), String>,
) -> Result<(), String> {
    get_range(host, path, limit, 0, cancel, |data, total, _| {
        write(data, total)
    })
}

fn text(host: PCWSTR, path: &str, cancel: &AtomicBool) -> Result<String, String> {
    let mut bytes = Vec::new();
    get(host, path, 2 * 1024 * 1024, cancel, |data, _| {
        bytes.extend_from_slice(data);
        Ok(())
    })?;
    String::from_utf8(bytes).map_err(error)
}

fn select_best_beta(arr: &[Value], current: &str, arch: &str) -> Result<Option<Release>, String> {
    let mut best: Option<Release> = None;
    let mut last_err: Option<String> = None;
    for item in arr {
        match select_with_beta(item, current, arch, true) {
            Ok(Some(rel)) => {
                let replace = match &best {
                    None => true,
                    Some(prev) => match (rel.semver_key(), prev.semver_key()) {
                        (Some(a), Some(b)) => cmp_semver(a, b) == std::cmp::Ordering::Greater,
                        _ => false,
                    },
                };
                if replace {
                    best = Some(rel);
                }
            }
            Ok(None) => {}
            Err(e) => {
                if last_err.is_none() {
                    last_err = Some(e);
                }
            }
        }
    }
    if best.is_some() {
        Ok(best)
    } else if let Some(e) = last_err {
        Err(e)
    } else {
        Ok(None)
    }
}

pub fn check_with_channel(beta: bool) -> Result<Option<Release>, String> {
    if !beta {
        let json = text(
            w!("api.github.com"),
            &format!("/repos/{REPO}/releases/latest"),
            &AtomicBool::new(false),
        )?;
        return select_with_beta(&serde_json::from_str(&json).map_err(error)?, CURRENT, ARCH, false);
    }
    let json = text(
        w!("api.github.com"),
        &format!("/repos/{REPO}/releases?per_page=10"),
        &AtomicBool::new(false),
    )?;
    let list: Value = serde_json::from_str(&json).map_err(error)?;
    let Some(arr) = list.as_array() else {
        return Ok(None);
    };
    select_best_beta(arr, CURRENT, ARCH)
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
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("临时更新目录不安全".into());
        }
        fs::create_dir_all(&dir).map_err(error)?;
        // 基于目标版本和摘要前 16 位定位断点续传缓存，并清理陈旧临时文件防止无限累积。
        let part_name = format!("YukiDesk-Part-{}.part", &digest[..16.min(digest.len())]);
        let part_path = dir.join(&part_name);
        if fs::symlink_metadata(&part_path).is_ok_and(|m| m.file_type().is_symlink()) {
            let _ = fs::remove_file(&part_path);
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            let now = std::time::SystemTime::now();
            for entry in entries.flatten() {
                let p = entry.path();
                if p.file_name().and_then(|n| n.to_str()) == Some(part_name.as_str()) {
                    continue;
                }
                let stale = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| now.duration_since(t).ok())
                    .is_none_or(|age| age > Duration::from_secs(7 * 86400));
                if stale || p.extension().is_some_and(|e| e == "part") {
                    let _ = fs::remove_file(p);
                }
            }
        }
        let mut existing_len = fs::metadata(&part_path).ok().map_or(0, |m| m.len());
        // 若 .part 已完整下载，先直接验哈希通过则秒过，避免误截断重新下载。
        if existing_len == self.size {
            if verify(&part_path, self.size, &digest).is_ok() {
                existing_len = self.size;
            } else {
                let _ = fs::remove_file(&part_path);
                existing_len = 0;
            }
        } else if existing_len > self.size {
            let _ = fs::remove_file(&part_path);
            existing_len = 0;
        }
        if existing_len < self.size {
            let download_once = |resume_at: u64| -> Result<(), String> {
                use std::io::{Seek, SeekFrom};
                let mut file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(resume_at == 0)
                    .share_mode(0)
                    .open(&part_path)
                    .map_err(error)?;
                if resume_at > 0 {
                    file.seek(SeekFrom::Start(resume_at)).map_err(error)?;
                }
                get_range(
                    w!("github.com"),
                    &self.path(&self.name),
                    self.size,
                    resume_at,
                    &transfer.cancelled,
                    |data, total, restart| {
                        if restart && resume_at > 0 {
                            // 服务端不支持 Range（返回 200），重置长度并回卷偏移从头写入。
                            file.set_len(0).map_err(error)?;
                            file.seek(SeekFrom::Start(0)).map_err(error)?;
                        }
                        file.write_all(data).map_err(error)?;
                        transfer
                            .progress
                            .store((99 * total / self.size.max(1)) as u8, Relaxed);
                        Ok(())
                    },
                )?;
                file.sync_all().map_err(error)?;
                drop(file);
                verify(&part_path, self.size, &digest)?;
                if transfer.cancelled.load(Relaxed) {
                    return Err("下载已取消".into());
                }
                Ok(())
            };
            let result = match download_once(existing_len) {
                Err(ref e) if e == "RANGE_416" && existing_len > 0 => {
                    // 416 Range Not Satisfiable：自动删除陈旧缓存并从 0 重新下载，杜绝死循环。
                    let _ = fs::remove_file(&part_path);
                    download_once(0)
                }
                other => other,
            };
            if let Err(e) = result {
                // 若校验失败删除坏包；网络中断/取消保留 .part 供下次断点续传。
                if e.contains("SHA-256") || e.contains("签名") || e.contains("超过预期") {
                    let _ = fs::remove_file(&part_path);
                }
                return Err(e);
            }
        }
        if transfer.cancelled.load(Relaxed) {
            return Err("下载已取消".into());
        }
        let mut random = [0u8; 8];
        unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
            .ok()
            .map_err(error)?;
        let path = dir.join(format!(
            "YukiDesk-Update-{:016x}.exe",
            u64::from_ne_bytes(random)
        ));
        fs::rename(&part_path, &path).map_err(error)?;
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
    #[test]
    fn rejects_prerelease_path_traversal_and_compares_semver() {
        assert!(!valid_prerelease("../evil"));
        assert!(!valid_prerelease("beta/1"));
        assert!(!valid_prerelease("beta..1"));
        assert!(valid_prerelease("beta.1"));
        assert!(parse_semver("3.2.0-../../evil").is_none());
        let b2 = parse_semver("3.2.0-beta.2").unwrap();
        let b10 = parse_semver("3.2.0-beta.10").unwrap();
        let rel = parse_semver("3.2.0").unwrap();
        assert_eq!(cmp_semver(b2, b10), std::cmp::Ordering::Less);
        assert_eq!(cmp_semver(b10, rel), std::cmp::Ordering::Less);
    }
    #[test]
    fn beta_channel_preserves_prerelease_flag_so_stable_beats_untagged_pre() {
        let mk = |tag: &str, pre: bool| {
            let ver = tag.trim_start_matches('v');
            let exe = format!("YukiDesk-Setup-x64-{ver}.exe");
            json!({
                "tag_name": tag,
                "draft": false,
                "prerelease": pre,
                "assets": [{
                    "name": exe,
                    "size": 100,
                    "digest": format!("sha256:{}", "a".repeat(64)),
                    "browser_download_url": format!("https://github.com/{REPO}/releases/download/{tag}/{exe}")
                }]
            })
        };
        let list = vec![mk("v3.2.0", true), mk("v3.2.0", false)];
        let best = select_best_beta(&list, "3.1.3", "x64").unwrap().unwrap();
        assert!(!best.is_prerelease, "正式版 3.2.0 必须胜过排在前面的无后缀 prerelease 3.2.0");
    }
}
