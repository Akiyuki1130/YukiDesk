//! 采样器持有所有驱动句柄及 COM 对象。UI 只读 Arc 快照，绘图期间不占采样锁。
mod counters;
mod gpu;
mod panel;
mod pawn;
mod processes;
mod setup;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

pub use counters::cpu_is_amd;
pub use panel::draw;
pub use pawn::run_temp_slave;
pub use setup::{configure_pawn, pawn_installed};

/// 仅在展开选卡菜单时枚举，顶栏被遮挡或暂停采样也能更换监测对象。
pub fn gpu_choices() -> Vec<(String, String)> {
    gpu::enumerate()
        .into_iter()
        .map(|g| (g.luid, g.name))
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub name: String,
    pub luid: String,
    pub usage: Option<f64>,
    pub temp: Option<f64>,
    pub mhz: Option<f64>,
    id: u64,
    aliases: Vec<u64>,
    vendor: u32,
    device: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Battery {
    pub percent: u8,
    pub remaining_minutes: Option<u32>,
    charging: bool,
    pub plugged: bool,
    saver: bool,
    pub active_scheme: Option<usize>,
}

impl Battery {
    pub fn status(&self) -> String {
        let state = if self.charging {
            "正在充电"
        } else if self.plugged {
            "已接通电源"
        } else {
            "使用电池"
        };
        let mut text = state.to_owned();
        if self.saver {
            text.push_str(" · 节能");
        }
        if let Some(minutes) = self.remaining_minutes {
            text.push_str(&format!(
                " · 预计剩余 {} 小时 {} 分",
                minutes / 60,
                minutes % 60
            ));
        }
        text
    }
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub cpu: Option<f64>,
    pub cpu_mhz: Option<f64>,
    pub cpu_temp: Option<f64>,
    soc_temp: Option<f64>,
    pub native_temp: bool,
    pub mem_speed: Option<f64>,
    pub mem_total: u64,
    pub mem_used: u64,
    /// 所有接口的实时字节速率。
    pub down: Option<f64>,
    pub up: Option<f64>,
    pub nic: Option<String>,
    pub gpus: Vec<Gpu>,
    pub battery: Option<Battery>,
    pub top_procs: Vec<processes::ProcEntry>,
    pub disk: Option<processes::DiskUsage>,
}

impl Snapshot {
    pub fn gpu(&self, luid: &str) -> Option<&Gpu> {
        let target = luid.split_once(':').and_then(|(hi, lo)| {
            Some(
                (u32::from_str_radix(hi, 16).ok()? as u64) << 32
                    | u32::from_str_radix(lo, 16).ok()? as u64,
            )
        });
        self.gpus
            .iter()
            .find(|g| {
                g.luid.eq_ignore_ascii_case(luid)
                    || target.is_some_and(|id| g.aliases.contains(&id))
            })
            .or_else(|| self.gpus.first())
    }

    pub fn mem_percent(&self) -> Option<f64> {
        (self.mem_total != 0).then(|| 100. * self.mem_used as f64 / self.mem_total as f64)
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
struct Enabled {
    cpu: bool,
    gpu: bool,
    memory: bool,
    network: bool,
    battery: bool,
}

#[cfg(test)]
const ALL: Enabled = Enabled {
    cpu: true,
    gpu: true,
    memory: true,
    network: true,
    battery: true,
};
const RECENT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Samples {
    enabled: Enabled,
    detailed: bool,
    paused: bool,
    history: VecDeque<(Instant, Arc<Snapshot>)>,
}

impl Samples {
    #[cfg(test)]
    fn publish(&mut self, enabled: Enabled, sample: Snapshot, now: Instant) {
        self.publish_mode(enabled, sample, now, false);
    }

    fn publish_mode(
        &mut self,
        enabled: Enabled,
        sample: Snapshot,
        now: Instant,
        coalesce_recent: bool,
    ) {
        // 设置变化时正在进行的采样可能已经过期。
        if enabled != self.enabled {
            return;
        }
        // 运行时若距离上次采样不足 750ms（例如展开详细面板触发的补采），原地刷新最新快照，
        // 保持趋势图 1Hz 时间轴稳定且不把快速悬停切屏塞满 60 点历史队列。
        if coalesce_recent
            && let Some((last_t, last_snap)) = self.history.back_mut()
            && now.duration_since(*last_t) < Duration::from_millis(750)
        {
            *last_snap = Arc::new(sample);
            return;
        }
        while self.history.len() >= 60
            || self
                .history
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) >= RECENT)
        {
            self.history.pop_front();
        }
        self.history.push_back((now, Arc::new(sample)));
    }
}

pub struct Metrics {
    samples: Arc<Mutex<Samples>>,
    wake: mpsc::SyncSender<()>,
}

impl Metrics {
    pub fn with_enabled(cpu: bool, gpu: bool, memory: bool, network: bool, battery: bool) -> Self {
        let (wake, listener) = mpsc::sync_channel(1);
        let samples = Arc::new(Mutex::new(Samples {
            enabled: Enabled {
                cpu,
                gpu,
                memory,
                network,
                battery,
            },
            ..Default::default()
        }));
        let storage = samples.clone();
        // 丢弃最后一个 Metrics 后通道自动断开，采样线程在本次调用结束后退出。
        let _ = thread::Builder::new()
            .name("YukiDesk metrics".into())
            .spawn(move || sample_loop(storage, listener));
        Self { samples, wake }
    }

    pub fn configure(&self, cpu: bool, gpu: bool, memory: bool, network: bool, battery: bool) {
        let enabled = Enabled {
            cpu,
            gpu,
            memory,
            network,
            battery,
        };
        let mut samples = self.samples.lock().unwrap();
        if enabled != samples.enabled {
            samples.enabled = enabled;
            samples.history.clear();
            let _ = self.wake.try_send(());
        }
    }

    pub fn set_detailed(&self, detailed: bool) {
        let mut samples = self.samples.lock().unwrap();
        if samples.detailed != detailed {
            samples.detailed = detailed;
            // 仅在展开详细面板时唤醒补采温度/频率/进程；收起面板时无需提前唤醒，
            // 防止快速进出 CPU/GPU 胶囊打乱 1Hz 采样周期。
            if detailed {
                let _ = self.wake.try_send(());
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let mut samples = self.samples.lock().unwrap();
        if samples.paused != paused {
            samples.paused = paused;
            let _ = self.wake.try_send(());
        }
    }

    pub fn refresh_now(&self) {
        let _ = self.wake.try_send(());
    }

    pub fn clone_wake(&self) -> mpsc::SyncSender<()> {
        self.wake.clone()
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.samples
            .lock()
            .unwrap()
            .history
            .back()
            .map(|(_, s)| s.clone())
            .unwrap_or_default()
    }

    fn trend(&self) -> Vec<(f32, Arc<Snapshot>)> {
        let now = Instant::now();
        self.samples
            .lock()
            .unwrap()
            .history
            .iter()
            .filter_map(|(t, s)| {
                let age = now.duration_since(*t);
                (age < RECENT).then(|| (1. - age.as_secs_f32() / 60., s.clone()))
            })
            .collect()
    }
}

fn sample_loop(samples: Arc<Mutex<Samples>>, wake: mpsc::Receiver<()>) {
    let _com = counters::Com::init();
    loop {
        let (enabled, paused) = {
            let s = samples.lock().unwrap();
            (s.enabled, s.paused)
        };
        if paused || enabled == Enabled::default() {
            if wake.recv().is_err() {
                return;
            }
            continue;
        }
        let mut counters = counters::Counters::new(enabled);
        let mut sensors = gpu::Sensors::default();
        let mut pawn = pawn::Probe::default();
        let mut last_extra = Instant::now() - Duration::from_secs(10);
        let mut last_bg_temp = Instant::now() - Duration::from_secs(10);
        let mut cached_bg_temp: Option<f64> = None;
        let mut cached_procs: Vec<processes::ProcEntry> = Vec::new();
        let mut cached_disk: Option<processes::DiskUsage> = None;
        loop {
            let (cur_enabled, detailed, cur_paused) = {
                let s = samples.lock().unwrap();
                (s.enabled, s.detailed, s.paused)
            };
            if cur_paused || cur_enabled != enabled {
                break;
            }
            let start = Instant::now();
            let mut sample = Snapshot::default();
            // 折叠态每 5s 做一次不唤醒独显的低频 CPU 温度巡检，使后台高温预警 Toast 真正生效。
            if enabled.cpu && cpu_is_amd() && (detailed || last_bg_temp.elapsed() >= Duration::from_secs(5)) {
                sample.cpu_temp = pawn.temperature().or_else(|| pawn.shared_temperature());
                sample.native_temp = sample.cpu_temp.is_some();
                if !detailed {
                    cached_bg_temp = sample.cpu_temp;
                    last_bg_temp = Instant::now();
                }
            } else if !detailed && enabled.cpu {
                sample.cpu_temp = cached_bg_temp;
            }
            if enabled.gpu || (detailed && enabled.cpu && cpu_is_amd() && !sample.native_temp) {
                sensors.poll(enabled, detailed, &mut sample);
            }
            counters.poll(detailed, &mut sample);
            if !detailed && sample.cpu_temp.is_some() {
                cached_bg_temp = sample.cpu_temp;
            }
            if detailed {
                if last_extra.elapsed() >= Duration::from_secs(2) {
                    cached_procs = processes::top_memory_processes(3);
                    cached_disk = processes::system_disk_usage();
                    last_extra = Instant::now();
                }
                sample.top_procs = cached_procs.clone();
                sample.disk = cached_disk;
            }
            samples
                .lock()
                .unwrap()
                .publish_mode(enabled, sample, Instant::now(), true);
            let interval = if enabled
                == (Enabled {
                    battery: true,
                    ..Default::default()
                }) {
                Duration::from_secs(30)
            } else {
                Duration::from_secs(1)
            };
            let delay = interval
                .saturating_sub(start.elapsed())
                .max(Duration::from_millis(100));
            match wake.recv_timeout(delay) {
                Ok(()) => {
                    let s = samples.lock().unwrap();
                    if s.paused || s.enabled != enabled {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ignores_old_config_and_bounds_time_and_memory() {
        let mut db = Samples {
            enabled: ALL,
            ..Default::default()
        };
        let start = Instant::now();
        db.publish(Enabled::default(), Snapshot::default(), start);
        assert!(db.history.is_empty());
        for _ in 0..200 {
            db.publish(ALL, Snapshot::default(), start);
        }
        assert_eq!(db.history.len(), 60);
        db.publish(ALL, Snapshot::default(), start + RECENT);
        assert_eq!(db.history.len(), 1);
    }

    #[test]
    fn data_unavailable_is_distinct_from_zero() {
        let mut sample = Snapshot::default();
        assert!(sample.gpu("").is_none());
        assert!(sample.mem_percent().is_none());
        sample.mem_total = 4000;
        assert_eq!(sample.mem_percent(), Some(0.0));
        sample.mem_used = 1000;
        assert_eq!(sample.mem_percent(), Some(25.0));
        for name in ["gpu1", "gpu2"] {
            sample.gpus.push(Gpu {
                luid: name.into(),
                ..Default::default()
            });
        }
        assert_eq!(sample.gpu("GPU2").unwrap().luid, "gpu2");
        assert_eq!(sample.gpu("disconnected").unwrap().luid, "gpu1");
    }
}
