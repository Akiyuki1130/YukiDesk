//! AMD Zen Tctl。固定使用仓库内的已签名模块，只读温度寄存器。
//! 与旧版 Global\YukiDeskTctl 共享相同的 16 字节布局，不接受其他进程的指令。
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
            INVALID_HANDLE_VALUE, LocalFree, HLOCAL,
        },
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Memory::*,
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE},
        },
    },
    core::{PCWSTR, w},
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
const MODULE: &[u8] = include_bytes!("../../../Resources/PawnIo/AMDFamily17.bin");
const DEVICE: PCWSTR = w!(r"\\?\GLOBALROOT\Device\PawnIO");
const SHARED: PCWSTR = w!(r"Global\YukiDeskTctl");
const MASTER: PCWSTR = w!("YukiDesk_SingleInstance_Mutex");
const MAGIC: u32 = 0x544C4339;

fn decode(raw: u32) -> Option<f64> {
    let mut c = (raw >> 21) as f64 * 0.125;
    if raw & 0x80000 != 0 || (raw & 0x30000) == 0x30000 {
        c -= 49.;
    }
    (0.0..=125.0).contains(&c).then_some(c)
}

fn open_device() -> Option<Handle> {
    unsafe {
        let h = Handle(
            CreateFileW(
                DEVICE,
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .ok()?,
        );
        let mut size = 0;
        DeviceIoControl(
            h.0,
            0xa1b22084,
            Some(MODULE.as_ptr().cast()),
            MODULE.len() as u32,
            None,
            0,
            Some(&mut size),
            None,
        )
        .ok()?;
        Some(h)
    }
}
fn read_device(h: &Handle) -> Option<f64> {
    let mut input = [0u8; 40];
    let op = b"ioctl_read_smn";
    input[..op.len()].copy_from_slice(op);
    input[32..].copy_from_slice(&0x59800u64.to_le_bytes());
    let mut result = 0u64;
    let mut size = 0;
    unsafe {
        DeviceIoControl(
            h.0,
            0xa1b22104,
            Some(input.as_ptr().cast()),
            input.len() as u32,
            Some((&raw mut result).cast()),
            8,
            Some(&mut size),
            None,
        )
        .ok()?;
    }
    if size != 8 {
        return None;
    }
    decode(result as u32)
}

#[derive(Default)]
pub(super) struct Probe {
    handle: Option<Handle>,
    retry: Option<Instant>,
    shared: Option<(Handle, View)>,
    shared_retry: Option<Instant>,
}
impl Probe {
    pub(super) fn temperature(&mut self) -> Option<f64> {
        let now = Instant::now();
        if self.handle.is_none() {
            if self.retry.is_some_and(|t| t > now) {
                return None;
            }
            self.retry = Some(now + Duration::from_secs(30));
            self.handle = open_device();
        }
        let value = read_device(self.handle.as_ref()?);
        if value.is_none() {
            self.handle = None;
            self.retry = Some(now + Duration::from_secs(2));
        }
        value
    }

    pub(super) fn shared_temperature(&mut self) -> Option<f64> {
        let now = Instant::now();
        if self.shared.is_none() {
            if self.shared_retry.is_some_and(|t| t > now) {
                return None;
            }
            self.shared_retry = Some(now + Duration::from_secs(5));
            let handle =
                Handle(unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, SHARED) }.ok()?);
            let addr = unsafe { MapViewOfFile(handle.0, FILE_MAP_READ, 0, 0, size_of::<Record>()) };
            if addr.Value.is_null() {
                return None;
            }
            self.shared = Some((handle, View(addr)));
        }
        let (_, view) = self.shared.as_ref()?;
        // 连续两次读取并校验 ticks 与 magic 一致，防止 16 字节共享结构体跨进程非原子读写撕裂。
        let mut data = unsafe { view.0.Value.cast::<Record>().read_volatile() };
        for _ in 0..3 {
            let check = unsafe { view.0.Value.cast::<Record>().read_volatile() };
            if check.magic == data.magic
                && check.ticks == data.ticks
                && check.celsius.to_bits() == data.celsius.to_bits()
            {
                break;
            }
            data = check;
        }
        let value = data.temperature(utc_ticks());
        if value.is_none() {
            self.shared = None;
            self.shared_retry = Some(now + Duration::from_secs(2));
        }
        value
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Record {
    magic: u32,
    celsius: f32,
    ticks: u64,
}
impl Record {
    fn temperature(self, now: u64) -> Option<f64> {
        (self.magic == MAGIC
            && now.abs_diff(self.ticks) <= 60_000_000
            && (0.0..=125.0).contains(&self.celsius))
        .then_some(self.celsius as f64)
    }
}
fn utc_ticks() -> u64 {
    let file = unsafe { GetSystemTimeAsFileTime() };
    // FILETIME (1601 年起算) 转为 .NET DateTime.UtcNow.Ticks。
    ((file.dwHighDateTime as u64) << 32 | file.dwLowDateTime as u64) + 504_911_232_000_000_000
}

struct View(MEMORY_MAPPED_VIEW_ADDRESS);
impl View {
    fn new(handle: &Handle, mode: FILE_MAP) -> Option<Self> {
        let addr = unsafe { MapViewOfFile(handle.0, mode, 0, 0, size_of::<Record>()) };
        if addr.Value.is_null() {
            None
        } else {
            Some(Self(addr))
        }
    }
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.0);
        }
    }
}

// 采样循环通过 Probe 持久持有映射视图；设置检测按需调用一次性读取。
pub(super) fn shared_temperature() -> Option<f64> {
    Probe::default().shared_temperature()
}

fn running() -> bool {
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, MASTER) }
        .map(Handle)
        .is_ok()
}

pub fn run_temp_slave() {
    if !super::cpu_is_amd() || !running() {
        return;
    }
    // 显式赋予 Administrators/SYSTEM 读写、Authenticated Users 只读权限，支持跨账号 UAC 且阻断低权进程篡改。
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let sd_ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;AU)"),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok()
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    let mapping = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            sd_ok.then_some(&sa as *const _),
            PAGE_READWRITE,
            0,
            size_of::<Record>() as u32,
            SHARED,
        )
    };
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if sd_ok && !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
    }
    let Ok(h) = mapping else {
        return;
    };
    // 必须贯穿整个 loop 持久持有命名 Section 句柄，否则 HandleCount 归零后名称会立刻从 \BaseNamedObjects 消失！
    let _mapping_guard = Handle(h);
    if already_exists {
        return;
    }
    let Some(view) = View::new(&_mapping_guard, FILE_MAP_WRITE) else {
        return;
    };
    let mut probe = Probe::default();
    let mut misses = 0;
    loop {
        let value = probe.temperature();
        let record = Record {
            magic: MAGIC,
            celsius: value.unwrap_or(-1.) as f32,
            ticks: utc_ticks(),
        };
        unsafe {
            view.0.Value.cast::<Record>().write_volatile(record);
        }
        if value.is_some() {
            misses = 0;
        } else {
            misses += 1;
        }
        if misses > 60 || !running() {
            return;
        }
        // 分段休眠 5×200ms，主进程退出或覆盖安装时最快 200ms 内立刻释放 YukiDesk.exe 映像锁。
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(200));
            if !running() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_tctl_masks() {
        assert_eq!(decode(432 << 21), Some(54.));
        assert_eq!(decode((824 << 21) | 0x80000), Some(54.));
        assert_eq!(decode((824 << 21) | 0x30000), Some(54.));
        assert_eq!(decode(u32::MAX), None);
    }
    #[test]
    fn rejects_stale_future_and_invalid_shared_values() {
        assert_eq!(size_of::<Record>(), 16);
        let r = Record {
            magic: MAGIC,
            ticks: 100_000_000,
            celsius: 52.,
        };
        assert_eq!(r.temperature(160_000_000), Some(52.));
        assert_eq!(r.temperature(160_000_001), None);
        assert_eq!(r.temperature(39_999_999), None);
        assert_eq!(
            Record {
                celsius: f32::NAN,
                ..r
            }
            .temperature(r.ticks),
            None
        );
        assert_eq!(Record { magic: 0, ..r }.temperature(r.ticks), None);
    }
}
