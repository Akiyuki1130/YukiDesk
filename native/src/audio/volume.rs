//! 仅跟随当前默认多媒体端点。应用按 PID 聚合，让同一进程的多个会话一起调节。
use super::{AppVolume, Notify, Shared, enumerator, notify, output, take_string};
use std::{
    collections::BTreeMap,
    ptr::null,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, PROPERTYKEY},
        Media::Audio::{Endpoints::*, *},
        System::{
            Com::{
                CLSCTX_ALL, STGM_READ,
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    },
    core::{GUID, Interface, PCWSTR, PWSTR, Result, implement},
};

#[derive(Clone, Copy)]
pub(super) enum Edit {
    Level(f32),
    Mute(bool),
}

pub(super) enum Command {
    Device,
    Volume,
    Mixer(bool),
    RefreshDevices,
    SetOutputDevice(String),
    SetMicMuted(bool),
    Write {
        epoch: u64,
        revision: u64,
        pid: Option<u32>,
        edit: Edit,
    },
}

#[derive(Default)]
pub(super) struct State {
    pub epoch: u64,
    pub revision: u64,
    pub panel_rev: u64,
    pub wake_hwnd: isize,
    pub volume: Option<f32>,
    pub muted: bool,
    pub output: String,
    pub apps: Vec<AppVolume>,
    pub devices: Vec<super::devices::AudioDevice>,
    pub mic_muted: Option<bool>,
    pub bt_batteries: Vec<super::devices::BluetoothBattery>,
}

impl State {
    pub fn preview(&mut self, pid: Option<u32>, edit: Edit) -> bool {
        let (level, mute) = if let Some(pid) = pid {
            let Some(app) = self.apps.iter_mut().find(|a| a.pid == pid) else {
                return false;
            };
            (&mut app.volume, &mut app.muted)
        } else {
            let Some(volume) = self.volume.as_mut() else {
                return false;
            };
            (volume, &mut self.muted)
        };
        match edit {
            Edit::Level(v) if *level != v => *level = v,
            Edit::Mute(v) if *mute != v => *mute = v,
            _ => return false,
        }
        self.revision = self.revision.wrapping_add(1);
        self.panel_rev = self.panel_rev.wrapping_add(1);
        true
    }

    // COM 回读期间滑块可能已再次移动，旧回调不能把新位置拉回去。
    fn update_master(&mut self, revision: u64, (level, muted): (f32, bool)) {
        if self.revision == revision
            && (self.volume != Some(level) || self.muted != muted)
        {
            self.volume = Some(level);
            self.muted = muted;
            self.panel_rev = self.panel_rev.wrapping_add(1);
            super::wake_ui(self.wake_hwnd);
        }
    }
    fn refresh(&mut self, mut next: Self) {
        if self.epoch != next.epoch || self.revision == next.revision {
            // 保留由后台异步维护的扩展设备/麦克风/蓝牙快照（避免被默认快照覆盖清空）
            if next.devices.is_empty() && !self.devices.is_empty() {
                next.devices = std::mem::take(&mut self.devices);
            }
            if next.mic_muted.is_none() && self.mic_muted.is_some() {
                next.mic_muted = self.mic_muted;
            }
            if next.bt_batteries.is_empty() && !self.bt_batteries.is_empty() {
                next.bt_batteries = std::mem::take(&mut self.bt_batteries);
            }
            let changed = self.volume != next.volume
                || self.muted != next.muted
                || self.output != next.output
                || self.apps != next.apps
                || self.devices != next.devices
                || self.mic_muted != next.mic_muted
                || self.bt_batteries != next.bt_batteries;
            next.wake_hwnd = self.wake_hwnd;
            next.panel_rev = if changed {
                self.panel_rev.wrapping_add(1)
            } else {
                self.panel_rev
            };
            *self = next;
            if changed {
                super::wake_ui(self.wake_hwnd);
            }
        }
    }

    fn update_extras(
        &mut self,
        devices: Option<Vec<super::devices::AudioDevice>>,
        mic_muted: Option<Option<bool>>,
        bt: Option<Vec<super::devices::BluetoothBattery>>,
    ) {
        let mut changed = false;
        if let Some(d) = devices
            && self.devices != d
        {
            self.devices = d;
            changed = true;
        }
        if let Some(m) = mic_muted
            && self.mic_muted != m
        {
            self.mic_muted = m;
            changed = true;
        }
        if let Some(b) = bt
            && self.bt_batteries != b
        {
            self.bt_batteries = b;
            changed = true;
        }
        if changed {
            self.panel_rev = self.panel_rev.wrapping_add(1);
            super::wake_ui(self.wake_hwnd);
        }
    }
}

#[implement(IMMNotificationClient, IAudioEndpointVolumeCallback)]
struct Watch(Notify<Command>);

impl IMMNotificationClient_Impl for Watch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        notify(&self.0, Command::Device);
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        notify(&self.0, Command::Device);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        notify(&self.0, Command::Device);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            notify(&self.0, Command::Device)
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, key: &PROPERTYKEY) -> Result<()> {
        if *key == FRIENDLY_NAME {
            notify(&self.0, Command::Device)
        }
        Ok(())
    }
}

impl IAudioEndpointVolumeCallback_Impl for Watch_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        notify(&self.0, Command::Volume);
        Ok(())
    }
}

// PKEY_Device_FriendlyName
const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

fn friendly_name(device: &IMMDevice) -> Result<String> {
    unsafe {
        let mut prop = device
            .OpenPropertyStore(STGM_READ)?
            .GetValue(&FRIENDLY_NAME)?;
        let text = PropVariantToStringAlloc(&prop).map(take_string);
        let _ = PropVariantClear(&mut prop);
        text
    }
}

fn process_name(pid: u32) -> String {
    if pid == 0 {
        return "系统声音".into();
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = [0; 1024];
            let mut len = buf.len() as u32;
            let read = QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(h);
            if read.is_ok() {
                let path = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(stem) = std::path::Path::new(&path).file_stem() {
                    return stem.to_string_lossy().into_owned();
                }
            }
        }
    }
    format!("应用 {pid}")
}

#[derive(Default)]
struct Group {
    row: AppVolume,
    active: bool,
    sessions: Vec<ISimpleAudioVolume>,
}

fn groups(device: &IMMDevice) -> Result<BTreeMap<u32, Group>> {
    let mut groups = BTreeMap::<u32, Group>::new();
    unsafe {
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            let Ok(session) = sessions.GetSession(i) else {
                continue;
            };
            let Ok(control) = session.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(volume) = session.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let (Ok(state), Ok(pid)) = (control.GetState(), control.GetProcessId()) else {
                continue;
            };
            if state != AudioSessionStateActive && state != AudioSessionStateInactive {
                continue;
            }
            let (Ok(level), Ok(muted)) = (volume.GetMasterVolume(), volume.GetMute()) else {
                continue;
            };
            let peak = session
                .cast::<IAudioMeterInformation>()
                .ok()
                .and_then(|m| m.GetPeakValue().ok())
                .unwrap_or(0.)
                .clamp(0., 1.);
            let group = groups.entry(pid).or_insert_with(|| Group {
                row: AppVolume {
                    pid,
                    name: process_name(pid),
                    muted: true,
                    ..Default::default()
                },
                ..Default::default()
            });
            let active = state == AudioSessionStateActive;
            if group.sessions.is_empty() || (active && !group.active) {
                group.row.volume = level.clamp(0., 1.);
            }
            group.row.peak = group.row.peak.max(peak);
            group.row.muted &= muted.as_bool();
            group.active |= active;
            group.sessions.push(volume);
        }
    }
    Ok(groups)
}

struct Endpoint {
    id: String,
    device: IMMDevice,
    volume: IAudioEndpointVolume,
    watch: Option<IAudioEndpointVolumeCallback>,
    groups: BTreeMap<u32, Group>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(cb) = &self.watch {
            let _ = unsafe { self.volume.UnregisterControlChangeNotify(cb) };
        }
    }
}

impl Endpoint {
    fn open(device: IMMDevice, id: String, watch: &IMMNotificationClient) -> Result<Self> {
        let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None)? };
        let cb = watch.cast::<IAudioEndpointVolumeCallback>()?;
        let watch = unsafe { volume.RegisterControlChangeNotify(&cb) }
            .ok()
            .map(|_| cb);
        Ok(Self {
            id,
            device,
            volume,
            watch,
            groups: Default::default(),
        })
    }

    fn read(&self) -> Result<(f32, bool)> {
        unsafe {
            Ok((
                self.volume.GetMasterVolumeLevelScalar()?.clamp(0., 1.),
                self.volume.GetMute()?.as_bool(),
            ))
        }
    }

    fn snapshot(&mut self, epoch: u64, revision: u64, mixer: bool) -> Result<State> {
        let (volume, muted) = self.read()?;
        self.groups = if mixer {
            groups(&self.device).unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        let mut rows = self.groups.values().collect::<Vec<_>>();
        rows.sort_by_key(|g| (!g.active, g.row.name.to_lowercase()));
        let apps = rows.into_iter().map(|g| g.row.clone()).collect();
        Ok(State {
            epoch,
            revision,
            panel_rev: 0,
            wake_hwnd: 0,
            volume: Some(volume),
            muted,
            apps,
            output: friendly_name(&self.device).unwrap_or_else(|_| "默认输出".into()),
            devices: Vec::new(),
            mic_muted: None,
            bt_batteries: Vec::new(),
        })
    }

    fn write(&self, pid: Option<u32>, change: Pending) {
        // 驱动可能拒绝修改。始终回读并发布实际值。
        unsafe {
            if let Some(pid) = pid {
                if let Some(group) = self.groups.get(&pid) {
                    for session in &group.sessions {
                        if let Some(v) = change.level {
                            let _ = session.SetMasterVolume(v, null());
                        }
                        if let Some(v) = change.mute {
                            let _ = session.SetMute(v, null());
                        }
                    }
                }
            } else {
                if let Some(v) = change.level {
                    let _ = self.volume.SetMasterVolumeLevelScalar(v, null());
                }
                if let Some(v) = change.mute {
                    let _ = self.volume.SetMute(v, null());
                }
            }
        }
    }
}

#[derive(Default)]
struct Pending {
    level: Option<f32>,
    mute: Option<bool>,
}

impl Pending {
    fn push(&mut self, edit: Edit) {
        match edit {
            Edit::Level(v) => self.level = Some(v),
            Edit::Mute(v) => self.mute = Some(v),
        }
    }
}

pub(super) fn run(rx: Receiver<Command>, notify: Notify<Command>, out: Shared<State>) {
    let watch: IMMNotificationClient = Watch(notify).into();
    let mut devices = None;
    let mut registered = false;
    let mut endpoint: Option<Endpoint> = None;
    let mut pending = BTreeMap::<Option<u32>, Pending>::new();
    let mut epoch = 0;
    let mut revision = 0;
    let mut mixer = false;
    let mut refresh = Instant::now();
    let mut flush = refresh;
    let mut bt_last = Instant::now() - Duration::from_secs(60);
    let mut mic_last = Instant::now() - Duration::from_secs(10);
    let mut need_extras = false;
    let mut stop = false;
    loop {
        let deadline = if pending.is_empty() {
            refresh
        } else {
            refresh.min(flush)
        };
        let now = Instant::now();
        if now < deadline {
            match rx.recv_timeout(deadline - now) {
                Ok(Command::Mixer(open)) => {
                    mixer = open;
                    if open {
                        need_extras = true;
                    }
                    refresh = Instant::now();
                }
                Ok(Command::RefreshDevices) => {
                    need_extras = true;
                    refresh = Instant::now();
                }
                Ok(Command::SetOutputDevice(id)) => {
                    let _ = super::devices::set_default_output(&id);
                    let devs = super::devices::list_output_devices();
                    out.lock().unwrap().update_extras(Some(devs), None, None);
                    refresh = Instant::now();
                }
                Ok(Command::SetMicMuted(muted)) => {
                    let actual =
                        super::devices::set_mic_muted(muted).or_else(super::devices::mic_muted);
                    out.lock().unwrap().update_extras(None, Some(actual), None);
                }
                Ok(Command::Device) => {
                    if mixer {
                        need_extras = true;
                    }
                    refresh = Instant::now();
                }
                Ok(Command::Write {
                    epoch: expected,
                    revision: latest,
                    pid,
                    edit,
                }) => {
                    if expected == epoch && endpoint.is_some() {
                        revision = latest;
                        // 合并高频拖动；同时保留静音和音量两个不同的修改。
                        if pending.is_empty() {
                            flush = Instant::now() + Duration::from_millis(32)
                        }
                        pending.entry(pid).or_default().push(edit);
                    }
                }
                Ok(Command::Volume) => {
                    if pending.is_empty() {
                        if let Some(values) = endpoint.as_ref().and_then(|e| e.read().ok()) {
                            out.lock().unwrap().update_master(revision, values);
                        } else {
                            refresh = Instant::now()
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => stop = true,
                Err(RecvTimeoutError::Timeout) => (),
            }
            if !stop {
                continue;
            }
        }
        if stop && pending.is_empty() {
            break;
        }
        if devices.is_none() {
            devices = enumerator().ok();
            registered = false;
        }
        if !registered && let Some(d) = &devices {
            // 首次注册失败后允许后续周期自愈重挂回调，避免永久退化为 3s 轮询。
            registered = unsafe { d.RegisterEndpointNotificationCallback(&watch) }.is_ok();
        }
        // 写之前重新确认 ID。设备切换后丢弃旧端点的队列，不把音量意外写到新设备。
        let current = devices.as_ref().and_then(|d| output(d).ok());
        if let Some((device, id)) = current {
            if let Some(bound) = &endpoint
                && bound.id.eq_ignore_ascii_case(&id)
            {
                let master = pending.contains_key(&None);
                let apps = pending.keys().any(Option::is_some);
                for (pid, change) in std::mem::take(&mut pending) {
                    bound.write(pid, change)
                }
                // 拖动时只回读主音量。等用户停下后再枚举进程、会话与设备属性。
                if !stop && now < refresh && (master || apps) {
                    if apps {
                        refresh = Instant::now() + Duration::from_millis(240);
                    }
                    if !master {
                        continue;
                    }
                    if let Ok(values) = bound.read() {
                        out.lock().unwrap().update_master(revision, values);
                        continue;
                    }
                }
            } else {
                epoch += 1;
                revision = 0;
                endpoint = Endpoint::open(device, id, &watch).ok();
            }
        } else {
            if endpoint.take().is_some() {
                epoch += 1;
                revision = 0;
            }
        }
        pending.clear();
        if stop {
            break;
        }
        let state = endpoint
            .as_mut()
            .and_then(|e| e.snapshot(epoch, revision, mixer).ok());
        if state.is_none() && endpoint.take().is_some() {
            epoch += 1;
            revision = 0;
        }
        out.lock().unwrap().refresh(state.unwrap_or(State {
            epoch,
            revision,
            ..Default::default()
        }));
        let need_mic = need_extras || (mixer && mic_last.elapsed() >= Duration::from_secs(1));
        let need_bt = need_extras || (mixer && bt_last.elapsed() >= Duration::from_secs(15));
        if need_mic || need_bt {
            let devs = need_extras.then(super::devices::list_output_devices);
            let mic = need_mic.then(|| {
                mic_last = Instant::now();
                super::devices::mic_muted()
            });
            let bt = need_bt.then(|| {
                bt_last = Instant::now();
                super::devices::bluetooth_batteries()
            });
            need_extras = false;
            out.lock().unwrap().update_extras(devs, mic, bt);
        }
        let watching = registered && endpoint.as_ref().is_some_and(|e| e.watch.is_some());
        refresh = Instant::now()
            + Duration::from_millis(if mixer {
                180
            } else if watching {
                30000
            } else {
                3000
            });
    }
    drop(endpoint);
    if registered && let Some(d) = &devices {
        let _ = unsafe { d.UnregisterEndpointNotificationCallback(&watch) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesces_slider_edits_without_losing_mute() {
        let mut p = Pending::default();
        p.push(Edit::Level(0.2));
        p.push(Edit::Mute(true));
        p.push(Edit::Level(0.7));
        assert_eq!((p.level, p.mute), (Some(0.7), Some(true)));
    }

    #[test]
    fn late_reads_do_not_undo_slider_or_mute_previews() {
        let mut state = State {
            epoch: 1,
            volume: Some(0.5),
            ..Default::default()
        };
        assert!(state.preview(None, Edit::Level(0.3)));
        assert!(!state.preview(None, Edit::Level(0.3)));
        assert!(state.preview(None, Edit::Mute(true)));
        state.update_master(1, (0.1, false));
        state.refresh(State {
            epoch: 1,
            revision: 1,
            volume: Some(0.1),
            ..Default::default()
        });
        assert_eq!((state.volume, state.muted), (Some(0.3), true));
        state.update_master(2, (0.29, true));
        assert_eq!(state.volume, Some(0.29));
        state.refresh(State {
            epoch: 2,
            volume: Some(0.8),
            ..Default::default()
        });
        assert_eq!((state.volume, state.muted), (Some(0.8), false));
    }

    #[test]
    fn stale_session_edits_never_change_system_audio() {
        let mut v = State {
            volume: Some(0.9),
            ..Default::default()
        };
        assert!(!v.preview(Some(42), Edit::Mute(true)));
        assert!(!v.muted);
        assert!(v.preview(None, Edit::Level(0.1)));
        assert_eq!(v.volume, Some(0.1));
    }
}
