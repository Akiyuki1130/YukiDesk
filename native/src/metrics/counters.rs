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

fn connect_wmi(ns: &str) -> Option<IWbemServices> {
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
        Some(services)
    }
}

fn wmi_query_max(
    services: &IWbemServices,
    query: &str,
    value: impl Fn(&IWbemClassObject) -> Option<f64>,
) -> Option<f64> {
    unsafe {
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

// 避免在主线程调用 WMI；限定行数，单个 Next 设超时，关闭温度面板无需阻塞退出。
fn wmi_max(ns: &str, query: &str, value: impl Fn(&IWbemClassObject) -> Option<f64>) -> Option<f64> {
    let services = connect_wmi(ns)?;
    wmi_query_max(&services, query, value)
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

/// CPU/PDH 差分计数器最小有效窗口（避免鼠标快速悬停唤醒在 0~1 个 15.6ms Windows tick 内采样
/// 导致 `total == 0` 显示横杠，或单 tick 忙碌量化成 100% 假峰值）。
const MIN_RATE_INTERVAL: Duration = Duration::from_millis(450);
/// `GetSystemTimes` 最小累计 tick（100ns 单位，2_500_000 = 250ms 逻辑核心总时间），过滤极短量化噪声。
const MIN_CPU_TOTAL_TICKS: u64 = 2_500_000;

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
    fn delta(self, before: Self) -> Option<(u64, u64)> {
        // GetSystemTimes 的内核时间已含系统空闲时间。
        let idle = self.idle.checked_sub(before.idle)?;
        let total = self
            .kernel
            .checked_sub(before.kernel)?
            .checked_add(self.user.checked_sub(before.user)?)?;
        (total != 0).then_some((idle, total))
    }
    #[cfg(test)]
    fn usage(self, before: Self) -> Option<f64> {
        let (idle, total) = self.delta(before)?;
        Some(100.0 * total.saturating_sub(idle) as f64 / total as f64)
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
        active_scheme: None,
    })
}

pub(super) struct Counters {
    flags: Enabled,
    ticks: Option<Ticks>,
    last_cpu_at: Option<Instant>,
    last_cpu: Option<f64>,
    last_pdh_at: Option<Instant>,
    last_cpu_mhz: Option<f64>,
    last_up: Option<f64>,
    last_down: Option<f64>,
    last_gpu_usage: Vec<(u64, f64)>,
    query: Option<Query>,
    base_mhz: Option<f64>,
    wmi_thermal: Option<IWbemServices>,
    thermal: Option<(Instant, Option<f64>)>,
    nic: Option<(Instant, Option<String>)>,
}
impl Counters {
    pub(super) fn new(flags: Enabled) -> Self {
        Self {
            flags,
            ticks: None,
            last_cpu_at: None,
            last_cpu: None,
            last_pdh_at: None,
            last_cpu_mhz: None,
            last_up: None,
            last_down: None,
            last_gpu_usage: Vec::new(),
            query: Query::new(flags),
            base_mhz: flags.cpu.then(base_mhz).flatten(),
            wmi_thermal: None,
            thermal: None,
            nic: None,
        }
    }
    /// 仅在经过足够时间窗口与总 tick 后推进 CPU 基准，否则保留上一次有效读数，
    /// 彻底杜绝高频唤醒引起的 `None`（横杠）或单 tick `100%` 尖峰。
    fn update_cpu(&mut self, now_ticks: Ticks, now: Instant) -> Option<f64> {
        match (self.ticks, self.last_cpu_at) {
            (None, _) => {
                self.ticks = Some(now_ticks);
                self.last_cpu_at = Some(now);
            }
            (Some(old), Some(prev_at)) if now.duration_since(prev_at) >= MIN_RATE_INTERVAL => {
                if let Some((idle, total)) = now_ticks.delta(old) {
                    if total >= MIN_CPU_TOTAL_TICKS {
                        let pct = (100.0 * total.saturating_sub(idle) as f64 / total as f64)
                            .clamp(0.0, 100.0);
                        self.ticks = Some(now_ticks);
                        self.last_cpu_at = Some(now);
                        self.last_cpu = Some(pct);
                    }
                } else {
                    // 系统时间回拨或计数器回绕时仅重置基准，保留已有读数等待下一有效周期
                    self.ticks = Some(now_ticks);
                    self.last_cpu_at = Some(now);
                }
            }
            _ => {}
        }
        self.last_cpu
    }
    fn poll_thermal(&mut self) -> Option<f64> {
        if self.wmi_thermal.is_none() {
            self.wmi_thermal = connect_wmi(r"ROOT\WMI");
        }
        let services = self.wmi_thermal.as_ref()?;
        let val = wmi_query_max(
            services,
            "SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature",
            |row| {
                let c = number(row, w!("CurrentTemperature"))? / 10.0 - 273.15;
                (0.0..150.0).contains(&c).then_some(c)
            },
        );
        if val.is_none() {
            // 连接失效或不支持时释放代理，退避后按需重连。
            self.wmi_thermal = None;
        }
        val
    }
    pub(super) fn poll(&mut self, detailed: bool, s: &mut Snapshot) {
        let now_instant = Instant::now();
        if self.flags.cpu {
            if let Some(now) = Ticks::read() {
                s.cpu = self.update_cpu(now, now_instant);
            } else {
                s.cpu = self.last_cpu;
            }
            if s.cpu_temp.is_none() {
                let now = Instant::now();
                if self.thermal.is_none_or(|(due, _)| now >= due) {
                    let zone = self.poll_thermal();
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
            if detailed {
                s.mem_speed = ram_speed();
            }
        }
        if self.flags.battery {
            let mut p = SYSTEM_POWER_STATUS::default();
            if unsafe { GetSystemPowerStatus(&mut p) }.is_ok() {
                s.battery = battery(p).map(|mut b| {
                    if detailed {
                        b.active_scheme = crate::os::active_power_scheme();
                    }
                    b
                });
            }
        }
        if self.flags.network && detailed {
            let now = Instant::now();
            if self.nic.as_ref().is_none_or(|(due, _)| now >= *due) {
                self.nic = Some((now + Duration::from_secs(15), crate::os::active_nic_name()));
            }
            s.nic = self.nic.as_ref().and_then(|(_, name)| name.clone());
        }
        if let Some(query) = self.query.as_mut() {
            let should_collect = !query.primed
                || self
                    .last_pdh_at
                    .is_none_or(|t| now_instant.duration_since(t) >= MIN_RATE_INTERVAL);
            if should_collect {
                let was_primed = query.primed;
                query.collect(if detailed { self.base_mhz } else { None }, detailed, s);
                self.last_pdh_at = Some(now_instant);
                if was_primed {
                    if s.cpu_mhz.is_some() {
                        self.last_cpu_mhz = s.cpu_mhz;
                    } else if detailed {
                        s.cpu_mhz = self.last_cpu_mhz;
                    }
                    if s.up.is_some() {
                        self.last_up = s.up;
                    } else {
                        s.up = self.last_up;
                    }
                    if s.down.is_some() {
                        self.last_down = s.down;
                    } else {
                        s.down = self.last_down;
                    }
                    if s.gpus.iter().any(|g| g.usage.is_some()) {
                        self.last_gpu_usage.clear();
                        for g in &s.gpus {
                            if let Some(u) = g.usage {
                                self.last_gpu_usage.push((g.id, u));
                            }
                        }
                    } else {
                        for g in &mut s.gpus {
                            if g.usage.is_none()
                                && let Some((_, u)) =
                                    self.last_gpu_usage.iter().find(|(id, _)| *id == g.id)
                            {
                                g.usage = Some(*u);
                            }
                        }
                    }
                }
            } else {
                // 短于最小差分窗口的补采直接复用上一次有效 PDH 读数；展开详情时直读最新已 primed CPU 频率避免闪现过期值。
                if detailed {
                    if query.primed {
                        self.last_cpu_mhz = query.read_cpu_mhz(self.base_mhz).or(self.last_cpu_mhz);
                    }
                    s.cpu_mhz = self.last_cpu_mhz;
                }
                s.up = self.last_up;
                s.down = self.last_down;
                for g in &mut s.gpus {
                    if let Some((_, u)) = self.last_gpu_usage.iter().find(|(id, _)| *id == g.id) {
                        g.usage = Some(*u);
                    }
                }
            }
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
    fn read_cpu_mhz(&self, mhz: Option<f64>) -> Option<f64> {
        if self.cpu.is_invalid() {
            return None;
        }
        let mut v = PDH_FMT_COUNTERVALUE::default();
        // PDH_FMT_NOCAP100 允许睿频超过标称频率。
        let format = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);
        if unsafe { PdhGetFormattedCounterValue(self.cpu, format, None, &mut v) } == 0 {
            mhz.zip(valid_value(&v))
                .map(|(base, pct)| base * pct / 100.)
                .filter(|v| *v > 0. && *v < 20000.)
        } else {
            None
        }
    }
    fn collect(&mut self, mhz: Option<f64>, detailed: bool, s: &mut Snapshot) {
        if unsafe { PdhCollectQueryData(self.handle) } != 0
            || !std::mem::replace(&mut self.primed, true)
        {
            return;
        }
        if detailed {
            s.cpu_mhz = self.read_cpu_mhz(mhz);
        }
        let (send, recv) = (self.send, self.recv);
        let mut sum = |counter| {
            self.array(counter).map(|items| {
                let mut phys_sum = 0.0f64;
                let mut any_phys = false;
                let mut all_sum = 0.0f64;
                for i in items {
                    let Some(v) = valid_value(&i.FmtValue) else {
                        continue;
                    };
                    all_sum += v;
                    let is_virt = !i.szName.is_null()
                        && is_virtual_nic(unsafe { i.szName.as_wide() });
                    if !is_virt {
                        phys_sum += v;
                        any_phys = true;
                    }
                }
                if any_phys { phys_sum } else { all_sum }
            })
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

fn is_virtual_nic(name: &[u16]) -> bool {
    let lower = String::from_utf16_lossy(name).to_ascii_lowercase();
    const PATTERNS: [&str; 15] = [
        "loopback",
        "teredo",
        "isatap",
        "vethernet",
        "wintun",
        "tap-windows",
        "wireguard",
        "tailscale",
        "clash",
        "mihomo",
        "sing-box",
        "hyper-v",
        "vmware",
        "virtualbox",
        "zerotier",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

fn gpu_usage(items: &[PDH_FMT_COUNTERVALUE_ITEM_W], gpus: &mut [Gpu]) {
    for gpu in gpus.iter_mut() {
        gpu.usage = Some(0.);
    }
    // 对齐 Windows 任务管理器计算口径：先按 (gpu_idx, phys, eng) 汇总同引擎跨进程占用（clamp 100%），
    // 再取该 GPU 全部硬件引擎的最大值，彻底杜绝看视频/录屏时 3D+Decode+Copy 叠加虚报 100%。
    let mut engines: Vec<(usize, u32, u32, f64)> = Vec::new();
    for i in items {
        if let Some(v) = valid_value(&i.FmtValue).filter(|n| *n > 0.)
            && !i.szName.is_null()
            && let Some((id, phys, eng)) = parse_gpu_engine(unsafe { i.szName.as_wide() })
            && let Some(gpu_idx) = gpus
                .iter()
                .position(|g| g.id == id || g.aliases.contains(&id))
        {
            if let Some(slot) = engines
                .iter_mut()
                .find(|(gi, p, e, _)| *gi == gpu_idx && *p == phys && *e == eng)
            {
                slot.3 = (slot.3 + v).min(100.);
            } else {
                engines.push((gpu_idx, phys, eng, v.min(100.)));
            }
        }
    }
    for (gpu_idx, _, _, usage) in engines {
        let cur = gpus[gpu_idx].usage.unwrap_or(0.);
        if usage > cur {
            gpus[gpu_idx].usage = Some(usage);
        }
    }
}

fn parse_dec_after(name: &[u16], tag: &str) -> u32 {
    let tag_len = tag.len();
    let Some(pos) = name
        .windows(tag_len)
        .position(|s| s.iter().copied().eq(tag.encode_utf16()))
    else {
        return 0;
    };
    let mut val = 0u32;
    for &c in &name[pos + tag_len..] {
        if (b'0' as u16..=b'9' as u16).contains(&c) {
            val = val.saturating_mul(10).saturating_add((c - b'0' as u16) as u32);
        } else {
            break;
        }
    }
    val
}

fn parse_gpu_engine(name: &[u16]) -> Option<(u64, u32, u32)> {
    let id = luid(name)?;
    let phys = parse_dec_after(name, "_phys_");
    let eng = parse_dec_after(name, "_eng_");
    Some((id, phys, eng))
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
    fn rapid_polls_keep_previous_cpu_without_dash_or_100_spike() {
        let mut c = Counters {
            flags: Enabled {
                cpu: true,
                ..Default::default()
            },
            ticks: None,
            last_cpu_at: None,
            last_cpu: None,
            last_pdh_at: None,
            last_cpu_mhz: None,
            last_up: None,
            last_down: None,
            last_gpu_usage: Vec::new(),
            query: None,
            base_mhz: None,
            wmi_thermal: None,
            thermal: None,
            nic: None,
        };
        let t0 = Instant::now();
        let b0 = Ticks {
            idle: 10_000_000,
            kernel: 20_000_000,
            user: 5_000_000,
        };
        assert_eq!(c.update_cpu(b0, t0), None);
        // 1 秒后正常采样（30% CPU）
        let b1 = Ticks {
            idle: 17_000_000,
            kernel: 28_000_000,
            user: 7_000_000,
        };
        let v1 = c.update_cpu(b1, t0 + Duration::from_secs(1)).unwrap();
        assert!((v1 - 30.0).abs() < 0.01);
        // 模拟鼠标快速在 CPU/GPU 间来回移动：10ms 后 0 tick 变化（绝不可变成 None 横杠）
        let v_same = c
            .update_cpu(b1, t0 + Duration::from_millis(1010))
            .unwrap();
        assert!((v_same - 30.0).abs() < 0.01);
        // 模拟 20ms 后恰好跨 1 个忙碌 tick（绝不可跳成 100%）
        let b_spike = Ticks {
            idle: b1.idle,
            kernel: b1.kernel + 156_250,
            user: b1.user,
        };
        let v_spike = c
            .update_cpu(b_spike, t0 + Duration::from_millis(1020))
            .unwrap();
        assert!((v_spike - 30.0).abs() < 0.01);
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
