//! 音频后台。COM 接口始终归创建它的工作线程所有，绘制只读取快照。
//! 每种需求独立启停，媒体来源超时不会阻塞混音器或频谱。
pub mod devices;
mod media;
mod panel;
mod spectrum;
mod volume;

pub use panel::Panel;

use std::sync::{
    Arc, Mutex, Weak,
    mpsc::{self, Receiver, Sender},
};
use windows::Win32::{
    Media::Audio::{IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender},
    System::{
        Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
    UI::WindowsAndMessaging::WHEEL_DELTA,
};
use windows::core::{PWSTR, Result};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppVolume {
    pub pid: u32,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub peak: f32,
}

#[derive(Debug, PartialEq)]
pub struct Cover {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    /// 预乘 BGRA，最长边不超过 384 像素。
    pub bgra: Vec<u8>,
}

impl Cover {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Self {
        Self {
            id: crate::draw::next_bitmap_id(),
            width,
            height,
            bgra,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub volume: Option<f32>,
    pub muted: bool,
    pub output: String,
    pub apps: Vec<AppVolume>,
    pub devices: Vec<devices::AudioDevice>,
    pub mic_muted: Option<bool>,
    pub bt_batteries: Vec<devices::BluetoothBattery>,
    pub bands: [f32; 16],
    pub has_session: bool,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub seekable: bool,
    pub track: u64,
    pub sources: Vec<(String, String)>,
    pub source: String,
    pub cover: Option<Arc<Cover>>,
}

type Shared<T> = Arc<Mutex<T>>;
type Notify<M> = Weak<Sender<M>>;

struct Worker<M, T> {
    tx: Arc<Sender<M>>,
    state: Shared<T>,
}

impl<M: Send + 'static, T: Default + Send + 'static> Worker<M, T> {
    fn new(
        name: &str,
        run: impl FnOnce(Receiver<M>, Notify<M>, Shared<T>) + Send + 'static,
    ) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let state = Shared::<T>::default();
        // 回调只持有弱引用。关闭模块即断开 channel，后台自行注销回调、释放端点。
        let notify = Arc::downgrade(&tx);
        let out = state.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                    run(rx, notify, out);
                    unsafe { RoUninitialize() };
                }
            })
            .ok()?;
        Some(Self { tx, state })
    }

    fn send(&self, command: M) {
        let _ = self.tx.send(command);
    }
}

fn notify<M>(target: &Notify<M>, command: M) {
    if let Some(tx) = target.upgrade() {
        let _ = tx.send(command);
    }
}

fn wake_ui(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(windows::Win32::Foundation::HWND(hwnd as *mut _)),
                crate::WM_WAKE,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn take_string(s: PWSTR) -> String {
    if s.is_null() {
        return String::new();
    }
    unsafe {
        let value = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0.cast()));
        value
    }
}

fn output(devices: &IMMDeviceEnumerator) -> Result<(IMMDevice, String)> {
    unsafe {
        let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let id = take_string(device.GetId()?);
        if id.is_empty() {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_FAIL,
            ));
        }
        Ok((device, id))
    }
}

#[derive(Default)]
pub struct Audio {
    volume: Option<Worker<volume::Command, volume::State>>,
    music: Option<Worker<media::Command, media::State>>,
    spectrum: Option<Worker<(), spectrum::State>>,
    preferred: String,
    mixer: bool,
    spectrum_idle: bool,
    wake_hwnd: isize,
}

impl Audio {
    pub fn start() -> Self {
        Self::default()
    }

    pub fn set_wake(&mut self, hwnd: windows::Win32::Foundation::HWND) {
        self.wake_hwnd = hwnd.0 as isize;
        if let Some(v) = &self.volume {
            v.state.lock().unwrap().wake_hwnd = self.wake_hwnd;
        }
        if let Some(m) = &self.music {
            m.state.lock().unwrap().wake_hwnd = self.wake_hwnd;
        }
        if let Some(spec) = &self.spectrum {
            spec.state.lock().unwrap().set_wake(self.wake_hwnd);
        }
    }

    pub fn media_revision(&self) -> (u64, bool) {
        self.music.as_ref().map_or((0, false), |m| {
            let s = m.state.lock().unwrap();
            (s.rev, s.playing())
        })
    }

    pub fn volume_revision(&self) -> u64 {
        self.volume
            .as_ref()
            .map_or(0, |v| v.state.lock().unwrap().panel_rev)
    }

    pub fn set_spectrum_idle(&mut self, enabled: bool) {
        self.spectrum_idle = enabled;
        if let Some(spec) = &self.spectrum {
            spec.state.lock().unwrap().set_idle_animation(enabled);
        }
    }

    /// 可反复调用。不可见的模块不保留设备、会话或 FFT 缓冲区。
    pub fn configure(&mut self, volume: bool, music: bool, spectrum: bool, preferred_source: &str) {
        if !volume {
            self.volume = None;
        } else if self.volume.is_none() {
            self.volume = Worker::new("YukiDesk CoreAudio", volume::run);
            if let Some(v) = &self.volume {
                v.state.lock().unwrap().wake_hwnd = self.wake_hwnd;
                if self.mixer {
                    v.send(volume::Command::Mixer(true));
                }
            }
        }
        if !music {
            self.music = None;
        } else if self.music.is_none() {
            self.preferred = preferred_source.to_owned();
            let source = self.preferred.clone();
            self.music = Worker::new("YukiDesk SMTC", move |rx, n, s| {
                media::run(rx, n, s, source)
            });
            if let Some(m) = &self.music {
                m.state.lock().unwrap().wake_hwnd = self.wake_hwnd;
            }
        } else if self.preferred != preferred_source
            && let Some(m) = &self.music
        {
            self.preferred = preferred_source.to_owned();
            m.send(media::Command::Preferred(self.preferred.clone()));
        }
        if !spectrum {
            self.spectrum = None;
        } else if self.spectrum.is_none() {
            self.spectrum = Worker::new("YukiDesk WASAPI", spectrum::run);
            if let Some(spec) = &self.spectrum {
                let mut st = spec.state.lock().unwrap();
                st.set_idle_animation(self.spectrum_idle);
                st.set_wake(self.wake_hwnd);
            }
        }
    }

    pub fn show_mixer(&mut self, open: bool) {
        if self.mixer == open {
            return;
        }
        self.mixer = open;
        if let Some(v) = &self.volume {
            v.send(volume::Command::Mixer(open))
        }
    }

    pub fn spectrum_interval(&self) -> Option<u32> {
        self.spectrum.as_ref().and_then(|spec| {
            spec.state
                .lock()
                .unwrap()
                .interval(std::time::Instant::now())
        })
    }

    pub fn spectrum_frame(&self) -> bool {
        self.spectrum.as_ref().is_some_and(|spec| {
            spec.state
                .lock()
                .unwrap()
                .changed(std::time::Instant::now())
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.read(false)
    }

    /// 只有提交顶栏帧时才记录柱高。打开面板和滚动调音不能吞掉静音后的归零帧。
    pub fn bar_snapshot(&self) -> Snapshot {
        self.read(true)
    }

    fn read(&self, bar: bool) -> Snapshot {
        let mut out = Snapshot::default();
        if let Some(v) = &self.volume {
            let state = v.state.lock().unwrap();
            out.volume = state.volume;
            out.muted = state.muted;
            if !bar {
                out.output.clone_from(&state.output);
                out.mic_muted = state.mic_muted;
                if self.mixer {
                    out.apps.clone_from(&state.apps);
                    out.devices.clone_from(&state.devices);
                    out.bt_batteries.clone_from(&state.bt_batteries);
                }
            }
        }
        if let Some(m) = &self.music {
            m.state.lock().unwrap().fill(&mut out, bar);
        }
        if let Some(spec) = &self.spectrum {
            let mut state = spec.state.lock().unwrap();
            let now = std::time::Instant::now();
            out.bands = if bar {
                state.draw(now)
            } else {
                state.frame(now)
            };
        }
        out
    }

    fn change(&self, pid: Option<u32>, edit: volume::Edit) {
        if let Some(v) = &self.volume {
            let mut state = v.state.lock().unwrap();
            if state.preview(pid, edit) {
                v.send(volume::Command::Write {
                    epoch: state.epoch,
                    revision: state.revision,
                    pid,
                    edit,
                });
            }
        }
    }

    pub fn set_volume(&self, value: f32) {
        if value.is_finite() {
            self.change(None, volume::Edit::Level(value.clamp(0., 1.)))
        }
    }

    pub fn wheel_volume(&self, delta: i16) {
        let Some(v) = &self.volume else { return };
        let level = v.state.lock().unwrap().volume;
        if let Some(level) = level {
            // 保留高精度滚轮的不足一格输入，也支持单条消息跨多格。
            self.set_volume(level + 0.02 * delta as f32 / WHEEL_DELTA as f32);
        }
    }

    pub fn set_mute(&self, value: bool) {
        self.change(None, volume::Edit::Mute(value))
    }

    pub fn app_volume(&self, pid: u32, value: f32) {
        if value.is_finite() {
            self.change(Some(pid), volume::Edit::Level(value.clamp(0., 1.)))
        }
    }

    pub fn app_mute(&self, pid: u32, value: bool) {
        self.change(Some(pid), volume::Edit::Mute(value))
    }

    pub fn refresh_devices(&self) {
        if let Some(v) = &self.volume {
            v.send(volume::Command::RefreshDevices);
        }
    }

    pub fn set_output_device(&self, id: String) {
        if let Some(v) = &self.volume {
            v.send(volume::Command::SetOutputDevice(id));
        }
    }

    pub fn set_mic_muted(&self, muted: bool) {
        if let Some(v) = &self.volume {
            {
                let mut st = v.state.lock().unwrap();
                st.mic_muted = Some(muted);
                st.panel_rev = st.panel_rev.wrapping_add(1);
            }
            v.send(volume::Command::SetMicMuted(muted));
        }
    }

    pub fn control(&self, direction: i32) {
        if let Some(m) = &self.music {
            m.send(media::Command::Control(direction.signum()))
        }
    }

    pub fn seek(&self, track: u64, position: f64) {
        if let Some(m) = &self.music
            && position.is_finite()
        {
            m.send(media::Command::Seek(track, position))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_wheel_scales_each_notch_and_clamps() {
        let (tx, _rx) = mpsc::channel();
        let state = Shared::<volume::State>::default();
        state.lock().unwrap().volume = Some(0.5);
        let mut audio = Audio::start();
        audio.volume = Some(Worker {
            tx: Arc::new(tx),
            state,
        });
        for (delta, expected) in [
            (120, 0.52),
            (-60, 0.51),
            (360, 0.57),
            (-120, 0.55),
            (i16::MAX, 1.),
            (i16::MIN, 0.),
        ] {
            audio.wheel_volume(delta);
            assert!((audio.snapshot().volume.unwrap() - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn disabled_services_hold_no_resources() {
        let mut a = Audio::start();
        a.configure(false, false, false, "");
        assert!(a.music.is_none() && a.spectrum.is_none() && a.volume.is_none());
        assert_eq!(a.snapshot(), Snapshot::default());
    }
}
