//! 显卡驱动只在需要时加载；所有 FFI 指针都由同一采样线程持有并在卸载前释放。
use super::{Enabled, Gpu, Snapshot};
use std::{
    ffi::c_void,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1},
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Memory::{LMEM_FIXED, LocalAlloc},
        },
    },
    core::{PCSTR, PCWSTR, s, w},
};

pub(super) fn enumerate() -> Vec<Gpu> {
    let mut gpus = Vec::<Gpu>::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return gpus;
    };
    for i in 0..64 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters(i) }) else {
            break;
        };
        let Ok(d) = (unsafe { adapter.GetDesc() }) else {
            continue;
        };
        let name =
            String::from_utf16_lossy(d.Description.split(|x| *x == 0).next().unwrap_or_default())
                .trim()
                .to_owned();
        if name.is_empty() || name.eq_ignore_ascii_case("Microsoft Basic Render Driver") {
            continue;
        }
        let (hi, lo) = (d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart);
        let id = ((hi as u64) << 32) | lo as u64;
        // 部分驱动为同一物理卡发布多个 DXGI 节点。与旧版一致只显示一个，
        // 同时保留各节点 LUID，以便合并计数器并还原已有配置。
        if let Some(gpu) = gpus.iter_mut().find(|g| g.name.eq_ignore_ascii_case(&name)) {
            gpu.aliases.push(id);
        } else {
            gpus.push(Gpu {
                name,
                id,
                luid: format!("{hi:08X}:{lo:08X}"),
                vendor: d.VendorId,
                device: d.DeviceId,
                ..Default::default()
            });
        }
    }
    gpus
}

#[derive(Default)]
pub(super) struct Sensors {
    adapters: Vec<Gpu>,
    last: Option<Instant>,
    retry: Option<Instant>,
    nv: Option<Nvidia>,
    amd: Option<Amd>,
}
impl Sensors {
    pub(super) fn poll(&mut self, flags: Enabled, detailed: bool, sample: &mut Snapshot) {
        let now = Instant::now();
        // 非展开态延长 DXGI 枚举间隔至 120s，避免频繁查询适配器。
        let enum_period = Duration::from_secs(if detailed { 30 } else { 120 });
        if self
            .last
            .is_none_or(|t| now.duration_since(t) >= enum_period)
        {
            let list = enumerate();
            if !self
                .adapters
                .iter()
                .map(|g| g.id)
                .eq(list.iter().map(|g| g.id))
            {
                self.nv = None;
                self.amd = None;
                self.retry = None;
            }
            self.adapters = list;
            self.last = Some(now);
        }
        for gpu in &mut self.adapters {
            gpu.temp = None;
            gpu.mhz = None;
        }
        // 仅在性能面板展开时初始化与轮询 NVML/ADL，避免在笔记本上每秒唤醒休眠独显。
        if detailed {
            if self.retry.is_none_or(|due| now >= due) {
                self.retry = Some(now + Duration::from_secs(60));
                if self.amd.is_none() && self.adapters.iter().any(|g| g.vendor == 0x1002) {
                    self.amd = Amd::new();
                }
                if self.nv.is_none() && flags.gpu && self.adapters.iter().any(|g| g.vendor == 0x10de)
                {
                    self.nv = Nvidia::new();
                }
            }
            if let Some(amd) = &self.amd {
                amd.poll(&mut self.adapters, flags.cpu, sample);
            }
            if flags.gpu
                && let Some(nv) = &self.nv
            {
                nv.poll(&mut self.adapters);
            }
        }
        if flags.gpu {
            sample.gpus.clone_from(&self.adapters);
        }
    }
}

struct Library(HMODULE);
impl Library {
    fn load(name: PCWSTR) -> Option<Self> {
        // 禁止在当前目录搜索 DLL。
        unsafe {
            LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .ok()
                .map(Self)
        }
    }
    // 调用者须保证函数签名与对应驱动导出一致，且不在 Library 释放后使用。
    unsafe fn get<T: Copy>(&self, name: PCSTR) -> Option<T> {
        let p = unsafe { GetProcAddress(self.0, name) }?;
        Some(unsafe { std::mem::transmute_copy(&p) })
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

type Device = *mut c_void;
type NvValue = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
type NvCall = unsafe extern "C" fn() -> i32;
struct Nvidia {
    _lib: Library,
    stop: NvCall,
    temp: NvValue,
    clock: NvValue,
    devices: Vec<(Device, String)>,
}
fn name_key(name: &str) -> String {
    name.to_ascii_lowercase()
        .replace("nvidia", "")
        .replace("geforce", "")
        .replace("(tm)", "")
        .replace("(r)", "")
        .split_whitespace()
        .collect()
}
impl Nvidia {
    fn new() -> Option<Self> {
        let lib = Library::load(w!("nvml.dll")).or_else(|| {
            let root = std::env::var_os("ProgramFiles")?;
            let path = std::path::PathBuf::from(root).join(r"NVIDIA Corporation\NVSMI\nvml.dll");
            if !path.is_absolute() || !path.is_file() {
                return None;
            }
            let wide = windows::core::HSTRING::from(path.as_os_str());
            Library::load(PCWSTR(wide.as_ptr()))
        })?;
        unsafe {
            let init: NvCall = lib.get(s!("nvmlInit_v2"))?;
            let count: unsafe extern "C" fn(*mut u32) -> i32 =
                lib.get(s!("nvmlDeviceGetCount_v2"))?;
            let by_index: unsafe extern "C" fn(u32, *mut Device) -> i32 =
                lib.get(s!("nvmlDeviceGetHandleByIndex_v2"))?;
            let name: unsafe extern "C" fn(Device, *mut u8, u32) -> i32 =
                lib.get(s!("nvmlDeviceGetName"))?;
            let temp = lib.get(s!("nvmlDeviceGetTemperature"))?;
            let clock = lib.get(s!("nvmlDeviceGetClockInfo"))?;
            let stop = lib.get(s!("nvmlShutdown"))?;
            if init() != 0 {
                return None;
            }
            let mut nv = Self {
                _lib: lib,
                stop,
                temp,
                clock,
                devices: Vec::new(),
            };
            let mut n = 0;
            if count(&mut n) != 0 {
                return None;
            }
            for i in 0..n.min(64) {
                let mut dev = null_mut();
                let mut buf = [0u8; 128];
                if by_index(i, &mut dev) != 0
                    || dev.is_null()
                    || name(dev, buf.as_mut_ptr(), buf.len() as u32) != 0
                {
                    continue;
                }
                let value =
                    String::from_utf8_lossy(buf.split(|v| *v == 0).next().unwrap_or_default());
                nv.devices.push((dev, name_key(&value)));
            }
            (!nv.devices.is_empty()).then_some(nv)
        }
    }
    fn poll(&self, adapters: &mut [Gpu]) {
        let only =
            self.devices.len() == 1 && adapters.iter().filter(|g| g.vendor == 0x10de).count() == 1;
        let mut used = 0u64;
        for gpu in adapters.iter_mut().filter(|g| g.vendor == 0x10de) {
            let key = name_key(&gpu.name);
            let Some((index, (dev, _))) = self
                .devices
                .iter()
                .enumerate()
                .find(|(i, (_, id))| used & (1 << i) == 0 && (only || *id == key))
            else {
                continue;
            };
            used |= 1 << index;
            let mut v = 0;
            unsafe {
                if (self.temp)(*dev, 0, &mut v) == 0 && v < 150 {
                    gpu.temp = Some(v.into());
                }
                if (self.clock)(*dev, 0, &mut v) == 0 && v > 0 && v < 10000 {
                    gpu.mhz = Some(v.into());
                }
            }
        }
    }
}
impl Drop for Nvidia {
    fn drop(&mut self) {
        unsafe {
            (self.stop)();
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdapterInfo {
    size: i32,
    index: i32,
    udid: [u8; 256],
    bus: i32,
    device: i32,
    function: i32,
    vendor: i32,
    name: [u8; 256],
    display: [u8; 256],
    present: i32,
    exists: i32,
    driver: [u8; 256],
    extra: [u8; 256],
    pnp: [u8; 256],
    os_index: i32,
}
#[repr(C)]
struct Log {
    size: i32,
    sensors: [[i32; 2]; 256],
}
impl Log {
    fn value(&self, i: usize) -> Option<f64> {
        let [valid, x] = self.sensors[i];
        (valid != 0).then_some(x.into())
    }
    fn temp(&self, i: usize) -> Option<f64> {
        self.value(i).filter(|t| (0.0..150.0).contains(t))
    }
}
type Alloc = unsafe extern "C" fn(i32) -> *mut c_void;
unsafe extern "C" fn allocate(size: i32) -> *mut c_void {
    if size <= 0 {
        return null_mut();
    }
    unsafe { LocalAlloc(LMEM_FIXED, size as usize).map_or(null_mut(), |p| p.0) }
}
struct Amd {
    _lib: Library,
    context: Device,
    destroy: unsafe extern "C" fn(Device) -> i32,
    read: unsafe extern "C" fn(Device, i32, *mut Log) -> i32,
    indices: Vec<(u32, i32)>,
}
fn amd_device(udid: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(udid).to_ascii_uppercase();
    let (_, rest) = text.split_once("PCI_VEN_1002&DEV_")?;
    u32::from_str_radix(rest.get(..4)?, 16).ok()
}
impl Amd {
    fn new() -> Option<Self> {
        let lib = Library::load(w!("atiadlxx.dll"))?;
        unsafe {
            let create: unsafe extern "C" fn(Alloc, i32, *mut Device) -> i32 =
                lib.get(s!("ADL2_Main_Control_Create"))?;
            let count: unsafe extern "C" fn(Device, *mut i32) -> i32 =
                lib.get(s!("ADL2_Adapter_NumberOfAdapters_Get"))?;
            let info: unsafe extern "C" fn(Device, *mut AdapterInfo, i32) -> i32 =
                lib.get(s!("ADL2_Adapter_AdapterInfo_Get"))?;
            let destroy = lib.get(s!("ADL2_Main_Control_Destroy"))?;
            let read = lib.get(s!("ADL2_New_QueryPMLogData_Get"))?;
            let mut context = null_mut();
            if !matches!(create(allocate, 0, &mut context), 0 | 4) || context.is_null() {
                return None;
            }
            let mut amd = Self {
                _lib: lib,
                context,
                destroy,
                read,
                indices: Vec::new(),
            };
            let mut n = 0;
            if count(context, &mut n) != 0 || !(1..=256).contains(&n) {
                return None;
            }
            let mut list = vec![std::mem::zeroed::<AdapterInfo>(); n as usize];
            if info(context, list.as_mut_ptr(), size_of_val(&*list) as i32) != 0 {
                return None;
            }
            for item in list {
                if let Some(id) = amd_device(&item.udid)
                    && !amd.indices.iter().any(|(old, _)| *old == id)
                {
                    amd.indices.push((id, item.index));
                }
            }
            (!amd.indices.is_empty()).then_some(amd)
        }
    }
    fn poll(&self, adapters: &mut [Gpu], cpu: bool, s: &mut Snapshot) {
        for gpu in adapters.iter_mut().filter(|g| g.vendor == 0x1002) {
            let Some((_, index)) = self.indices.iter().find(|(dev, _)| gpu.device == *dev) else {
                continue;
            };
            let mut log = Log {
                size: size_of::<Log>() as i32,
                sensors: [[0; 2]; 256],
            };
            if !matches!(
                unsafe { (self.read)(self.context, *index, &mut log) },
                0 | 4
            ) {
                continue;
            }
            // PMLog 的 EDGE/GFX 温度与 GFXCLK 时钟。
            gpu.temp = log.temp(8).or_else(|| log.temp(28));
            gpu.mhz = log.value(1).filter(|v| *v > 0. && *v < 10000.);
            // 只从核显取 CPU 封装传感器；SoC 用于 ACPI 也无法提供数据时的回退。
            if cpu && !s.native_temp && gpu.name.to_ascii_lowercase().contains("graphics") {
                s.cpu_temp = s.cpu_temp.or_else(|| log.temp(32));
                if log.value(23).is_some() {
                    s.soc_temp = s.soc_temp.or_else(|| log.temp(29));
                }
            }
        }
    }
}
impl Drop for Amd {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.context);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_vendor_without_matching_unrelated_devices() {
        assert_eq!(amd_device(b"PCI_VEN_1002&DEV_15bf&SUBSYS_1"), Some(0x15bf));
        assert_eq!(amd_device(b"PCI_VEN_10de&DEV_15bf&SUBSYS_1"), None);
        assert_eq!(name_key("RTX 4090"), name_key("NVIDIA GeForce RTX 4090"));
        assert_eq!(size_of::<AdapterInfo>(), 1572);
        assert_eq!(size_of::<Log>(), 2052);
    }
}
