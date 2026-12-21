//! 音频后台。COM 接口始终归创建它的工作线程所有，绘制只读取快照。
//! 每种需求独立启停，媒体来源超时不会阻塞混音器或频谱。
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
};
use windows::core::{PWSTR, Result};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppVolume {
    pub pid: u32,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, PartialEq)]
pub struct Cover {
    pub width: u32,
    pub height: u32,
    /// 预乘 BGRA，最长边不超过 384 像素。
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub volume: Option<f32>,
    pub muted: bool,
    pub output: String,
    pub apps: Vec<AppVolume>,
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
    spectrum: Option<Worker<(), [f32; 16]>>,
    preferred: String,
    mixer: bool,
}

impl Audio {
    pub fn start() -> Self {
        Self::default()
    }

    /// 可反复调用。不可见的模块不保留设备、会话或 FFT 缓冲区。
    pub fn configure(&mut self, volume: bool, music: bool, spectrum: bool, preferred_source: &str) {
        if !volume {
            self.volume = None;
        } else if self.volume.is_none() {
            self.volume = Worker::new("YukiDesk CoreAudio", volume::run);
            if self.mixer
                && let Some(v) = &self.volume
            {
                v.send(volume::Command::Mixer(true));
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

    /// 定时器只需判断是否有可见频谱，无须克隆歌名、封面引用和应用列表。
    pub fn audible(&self) -> bool {
        self.spectrum
            .as_ref()
            .is_some_and(|spec| spec.state.lock().unwrap().iter().any(|&level| level > 0.01))
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut out = Snapshot::default();
        if let Some(v) = &self.volume {
            let state = v.state.lock().unwrap();
            out.volume = state.volume;
            out.muted = state.muted;
            out.output.clone_from(&state.output);
            if self.mixer {
                out.apps.clone_from(&state.apps)
            }
        }
        if let Some(m) = &self.music {
            m.state.lock().unwrap().fill(&mut out);
        }
        if let Some(spec) = &self.spectrum {
            out.bands = *spec.state.lock().unwrap();
        }
        out
    }

    fn change(&self, pid: Option<u32>, edit: volume::Edit) {
        if let Some(v) = &self.volume {
            let mut state = v.state.lock().unwrap();
            if state.preview(pid, edit) {
                v.send(volume::Command::Write {
                    epoch: state.epoch,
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
    fn disabled_services_hold_no_resources() {
        let mut a = Audio::start();
        a.configure(false, false, false, "");
        assert!(a.music.is_none() && a.spectrum.is_none() && a.volume.is_none());
        assert_eq!(a.snapshot(), Snapshot::default());
    }
}
