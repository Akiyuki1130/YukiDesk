use super::{Battery, Enabled, Gpu, Snapshot};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::FILETIME,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Performance::*,
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            Registry::*,
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
            Variant::VARIANT,
            Wmi::*,
        },
    },
    core::{BSTR, PCWSTR, w},
};

const CPU_KEY: PCWSTR = w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");

pub fn cpu_is_amd() -> bool {
    static AMD: OnceLock<bool> = OnceLock::new();
    *AMD.get_or_init(|| {
        let mut buf = [0u16; 64];
        let mut size = size_of_val(&buf) as u32;
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                CPU_KEY,
                w!("VendorIdentifier"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        result.is_ok()
            && buf
                .split(|c| *c == 0)
                .next()
                .unwrap_or_default()
                .iter()
                .copied()
                .eq("AuthenticAMD".encode_utf16())
    })
}

fn base_mhz() -> Option<f64> {
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            CPU_KEY,
            w!("~MHz"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    (value > 0).then_some(value as f64)
}

pub(super) struct Com;
impl Com {
    pub(super) fn init() -> Option<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()? };
        Some(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

// 避免在主线程调用 WMI；限定行数，单个 Next 设超时，关闭温度面板无需阻塞退出。
fn wmi_max(ns: &str, query: &str, value: impl Fn(&IWbemClassObject) -> Option<f64>) -> Option<f64> {
    unsafe {
        let empty = BSTR::new();
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let services = locator
            .ConnectServer(&ns.into(), &empty, &empty, &empty, 0, &empty, None)
            .ok()?;
        // 仅对本机 WMI 代理配置 Windows 身份验证，避免改变整个应用的 COM 安全设置。
        use windows::Win32::System::Com::{
            CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
        };
        const RPC_C_AUTHN_WINNT: u32 = 10;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            0,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .ok()?;
        let data = services
            .ExecQuery(
                &"WQL".into(),
                &query.into(),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let mut best = None;
        for _ in 0..64 {
            let mut row = [None];
            let mut count = 0;
            if data.Next(1000, &mut row, &mut count).is_err() || count == 0 {
                break;
            }
            if let Some(v) = row[0].as_ref().and_then(&value) {
                best = Some(best.map_or(v, |old: f64| old.max(v)));
            }
        }
        best
    }
}
fn number(row: &IWbemClassObject, key: PCWSTR) -> Option<f64> {
    let mut val = VARIANT::default();
    unsafe {
        row.Get(key, 0, &mut val, None, None).ok()?;
    }
    f64::try_from(&val).ok()
}
fn ram_speed() -> Option<f64> {
    static RAM: OnceLock<Option<f64>> = OnceLock::new();
    *RAM.get_or_init(|| {
        wmi_max(
            r"ROOT\CIMV2",
            "SELECT ConfiguredClockSpeed, Speed FROM Win32_PhysicalMemory",
            |row| {
                [w!("ConfiguredClockSpeed"), w!("Speed")]
                    .into_iter()
                    .filter_map(|key| number(row, key))
                    .find(|v| *v > 0. && *v < 20000.)
            },
        )
    })
}
fn thermal_zone() -> Option<f64> {
    wmi_max(
        r"ROOT\WMI",
        "SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature",
        |row| {
            let c = number(row, w!("CurrentTemperature"))? / 10.0 - 273.15;
            (0.0..150.0).contains(&c).then_some(c)
        },
    )
}

#[derive(Clone, Copy)]
struct Ticks {
    idle: u64,
    kernel: u64,
    user: u64,
}
impl Ticks {
    fn read() -> Option<Self> {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe {
            GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
        }
        let ticks = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        Some(Self {
            idle: ticks(idle),
            kernel: ticks(kernel),
            user: ticks(user),
        })
    }
    fn usage(self, before: Self) -> Option<f64> {
        // GetSystemTimes 的内核时间已含系统空闲时间。
        let idle = self.idle.checked_sub(before.idle)?;
        let total = self
            .kernel
            .checked_sub(before.kernel)?
            .checked_add(self.user.checked_sub(before.user)?)?;
        (total != 0).then(|| 100.0 * total.saturating_sub(idle) as f64 / total as f64)
    }
}

fn battery(status: SYSTEM_POWER_STATUS) -> Option<Battery> {
    if status.BatteryFlag & 128 != 0 || status.BatteryLifePercent > 100 {
        return None;
    }
    let charging = status.BatteryFlag & 8 != 0;
    let plugged = status.ACLineStatus == 1;
    Some(Battery {
        percent: status.BatteryLifePercent,
        charging,
        plugged,
        saver: status.SystemStatusFlag == 1,
        remaining_minutes: (!plugged && !charging && status.BatteryLifeTime != u32::MAX)
            .then_some(status.BatteryLifeTime / 60),
    })
}

pub(super) struct Counters {
    flags: Enabled,
    ticks: Option<Ticks>,
    query: Option<Query>,
    base_mhz: Option<f64>,
    thermal: Option<(Instant, Option<f64>)>,
}
impl Counters {
    pub(super) fn new(flags: Enabled) -> Self {
        Self {
            flags,
            ticks: None,
            query: Query::new(flags),
            base_mhz: flags.cpu.then(base_mhz).flatten(),
            thermal: None,
        }
    }
    pub(super) fn poll(&mut self, s: &mut Snapshot) {
        if self.flags.cpu {
            if let Some(now) = Ticks::read() {
                s.cpu = self.ticks.replace(now).and_then(|old| now.usage(old));
            }
            if s.cpu_temp.is_none() {
                let now = Instant::now();
                if self.thermal.is_none_or(|(due, _)| now >= due) {
                    let zone = thermal_zone();
                    // 台式机通常无此传感器。失败时降低查询频率。
                    self.thermal = Some((
                        now + Duration::from_secs(if zone.is_some() { 5 } else { 60 }),
                        zone,
                    ));
                }
                s.cpu_temp = self.thermal.and_then(|(_, v)| v).or(s.soc_temp);
            }
        }
        if self.flags.memory {
            let mut mem = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
                s.mem_total = mem.ullTotalPhys;
                s.mem_used = s.mem_total.saturating_sub(mem.ullAvailPhys);
            }
            s.mem_speed = ram_speed();
        }
        if self.flags.battery {
            let mut p = SYSTEM_POWER_STATUS::default();
            if unsafe { GetSystemPowerStatus(&mut p) }.is_ok() {
                s.battery = battery(p);
            }
        }
        if let Some(query) = self.query.as_mut() {
            query.collect(self.base_mhz, s);
        }
    }
}

#[derive(Default)]
struct Query {
    handle: PDH_HQUERY,
    gpu: PDH_HCOUNTER,
    recv: PDH_HCOUNTER,
    send: PDH_HCOUNTER,
    cpu: PDH_HCOUNTER,
    data: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
    primed: bool,
}
impl Drop for Query {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                PdhCloseQuery(self.handle);
            }
        }
    }
}
impl Query {
    fn new(flags: Enabled) -> Option<Self> {
        if !(flags.cpu || flags.gpu || flags.network) {
            return None;
        }
        let mut q = Self::default();
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q.handle) != 0 {
                return None;
            }
            let add = |path| {
                let mut c = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(q.handle, path, 0, &mut c) == 0 {
                    c
                } else {
                    PDH_HCOUNTER::default()
                }
            };
            if flags.gpu {
                q.gpu = add(w!(r"\GPU Engine(*)\Utilization Percentage"));
            }
            if flags.network {
                q.recv = add(w!(r"\Network Interface(*)\Bytes Received/sec"));
                q.send = add(w!(r"\Network Interface(*)\Bytes Sent/sec"));
            }
            if flags.cpu {
                q.cpu = add(w!(
                    r"\Processor Information(_Total)\% Processor Performance"
                ));
            }
        }
        Some(q)
    }
    fn collect(&mut self, mhz: Option<f64>, s: &mut Snapshot) {
        if unsafe { PdhCollectQueryData(self.handle) } != 0
            || !std::mem::replace(&mut self.primed, true)
        {
            return;
        }
        if !self.cpu.is_invalid() {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            // PDH_FMT_NOCAP100 允许睿频超过标称频率。
            let format = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);
            if unsafe { PdhGetFormattedCounterValue(self.cpu, format, None, &mut v) } == 0 {
                s.cpu_mhz = mhz
                    .zip(valid_value(&v))
                    .map(|(base, pct)| base * pct / 100.)
                    .filter(|v| *v > 0. && *v < 20000.);
            }
        }
        let (send, recv) = (self.send, self.recv);
        let mut sum = |counter| {
            self.array(counter)
                .map(|items| items.iter().filter_map(|i| valid_value(&i.FmtValue)).sum())
        };
        s.up = sum(send);
        s.down = sum(recv);
        if let Some(items) = self.array(self.gpu) {
            gpu_usage(items, &mut s.gpus);
        }
    }
    fn array(&mut self, counter: PDH_HCOUNTER) -> Option<&[PDH_FMT_COUNTERVALUE_ITEM_W]> {
        if counter.is_invalid() {
            return None;
        }
        // 与一个查询的多个通配符共享对齐的缓冲区。实例变化时重查所需字节数再扩容。
        let mut count = 0;
        let mut bytes = size_of_val(&*self.data) as u32;
        let mut result = PDH_MORE_DATA;
        if bytes > 0 {
            result = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    Some(self.data.as_mut_ptr()),
                )
            };
        }
        if result == PDH_MORE_DATA {
            bytes = 0;
            if unsafe {
                PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None)
            } != PDH_MORE_DATA
                || !(1..=(16 << 20)).contains(&bytes)
            {
                return None;
            }
            self.data.resize(
                (bytes as usize)
                    .max(4096)
                    .div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()),
                Default::default(),
            );
            bytes = size_of_val(&*self.data) as u32;
            result = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    Some(self.data.as_mut_ptr()),
                )
            };
        }
        if result != 0 {
            return None;
        }
        self.data.get(..count as usize)
    }
}
fn valid_value(v: &PDH_FMT_COUNTERVALUE) -> Option<f64> {
    if v.CStatus > PDH_CSTATUS_NEW_DATA {
        return None;
    }
    let value = unsafe { v.Anonymous.doubleValue };
    (value.is_finite() && value >= 0.).then_some(value)
}

fn gpu_usage(items: &[PDH_FMT_COUNTERVALUE_ITEM_W], gpus: &mut [Gpu]) {
    for gpu in gpus.iter_mut() {
        gpu.usage = Some(0.);
    }
    for i in items {
        // 不为每个进程的 GPU 引擎分配字符串；只解析有占用的实例。
        if let Some(v) = valid_value(&i.FmtValue).filter(|n| *n > 0.)
            && !i.szName.is_null()
            && let Some(id) = luid(unsafe { i.szName.as_wide() })
            && let Some(gpu) = gpus
                .iter_mut()
                .find(|g| g.id == id || g.aliases.contains(&id))
        {
            gpu.usage = Some((gpu.usage.unwrap_or(0.) + v).min(100.));
        }
    }
}

fn luid(name: &[u16]) -> Option<u64> {
    let start = name
        .windows(7)
        .position(|s| s.iter().copied().eq("luid_0x".encode_utf16()))?
        + 7;
    let parts = name.get(start..start + 19)?;
    if !parts[8..11].iter().copied().eq("_0x".encode_utf16()) {
        return None;
    }
    parts[..8]
        .iter()
        .chain(&parts[11..])
        .try_fold(0u64, |id, &c| {
            Some((id << 4) | char::from_u32(c.into())?.to_digit(16)? as u64)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_luid_without_allocating_instance_strings() {
        let parse = |s: &str| luid(&s.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            parse("pid_78_luid_0x806f0001_0xABcD0230_phys_0_eng_1"),
            Some(0x806f0001abcd0230)
        );
        assert_eq!(parse("luid_0x0_0x0"), None);
        assert_eq!(parse("luid_0x00000000_0xZZZZ1111"), None);
    }
    #[test]
    fn usage_accounts_for_idle_and_counter_reset() {
        let before = Ticks {
            idle: 12,
            kernel: 18,
            user: 7,
        };
        let after = Ticks {
            idle: 18,
            kernel: 25,
            user: 10,
        };
        assert_eq!(after.usage(before), Some(40.));
        assert_eq!(before.usage(after), None);
        assert_eq!(before.usage(before), None);
    }
    #[test]
    fn battery_filters_unknown_times_and_absent_cells() {
        let mut state = SYSTEM_POWER_STATUS {
            BatteryLifePercent: 55,
            BatteryLifeTime: 5400,
            ..Default::default()
        };
        let p = battery(state).unwrap();
        assert_eq!(p.remaining_minutes, Some(90));
        state.BatteryLifeTime = u32::MAX;
        assert!(battery(state).unwrap().remaining_minutes.is_none());
        state.BatteryFlag = 128;
        assert!(battery(state).is_none());
    }
}
