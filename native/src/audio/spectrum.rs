//! WASAPI 播放环回，只分析当前输出，不使用麦克风，不保存音频。
//! 2048 点汉宁窗 + 对数频段。预分配 FFT 表，静音时跳过变换。
use super::{Notify, Shared, enumerator, output};
use std::{
    f32::consts::TAU,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, PROPERTYKEY, WAIT_TIMEOUT},
        Media::Audio::*,
        System::{
            Com::{CLSCTX_ALL, CoTaskMemFree},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{GUID, PCWSTR, Result, implement},
};

#[implement(IMMNotificationClient)]
struct DeviceWatch(Arc<AtomicBool>);

impl IMMNotificationClient_Impl for DeviceWatch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.0.store(true, Ordering::Relaxed);
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        self.0.store(true, Ordering::Relaxed);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            self.0.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

const N: usize = 2048;
const BANDS: usize = 16;
const SILENCE: [f32; BANDS] = [0.; BANDS];
const NO_DATA: Duration = Duration::from_millis(100);
const IDLE_AFTER: Duration = Duration::from_secs(30);
const IDLE_FRAME_MS: u32 = 67;
const PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// 采集、上次有效信号时间、顶栏渲染互相独立。即使驱动阻塞也能清除旧波形。
pub(super) struct State {
    bands: [f32; BANDS],
    last_sound: Instant,
    drawn: [f32; BANDS],
    idle_animation: bool,
    wake_hwnd: isize,
}

impl Default for State {
    fn default() -> Self {
        Self {
            bands: SILENCE,
            last_sound: Instant::now(),
            drawn: SILENCE,
            idle_animation: true,
            wake_hwnd: 0,
        }
    }
}

impl State {
    pub(super) fn set_idle_animation(&mut self, enabled: bool) {
        self.idle_animation = enabled;
    }

    pub(super) fn set_wake(&mut self, hwnd: isize) {
        self.wake_hwnd = hwnd;
    }

    fn publish(&mut self, bands: [f32; BANDS], now: Instant) {
        let was_silent = self.bands == SILENCE;
        self.bands = bands;
        if bands != SILENCE {
            self.last_sound = now;
            if was_silent {
                super::wake_ui(self.wake_hwnd);
            }
        } else if !was_silent {
            super::wake_ui(self.wake_hwnd);
        }
    }

    pub(super) fn interval(&self, now: Instant) -> Option<u32> {
        let elapsed = now.saturating_duration_since(self.last_sound);
        if self.idle_animation && elapsed >= IDLE_AFTER {
            Some(IDLE_FRAME_MS)
        } else if self.drawn != SILENCE || (elapsed < NO_DATA && self.bands != SILENCE) {
            Some(33)
        } else {
            None
        }
    }

    pub(super) fn frame(&self, now: Instant) -> [f32; BANDS] {
        let elapsed = now.saturating_duration_since(self.last_sound);
        if elapsed < NO_DATA {
            return self.bands;
        }
        if !self.idle_animation || elapsed < IDLE_AFTER {
            return SILENCE;
        }

        // 待机涟漪按单调时钟推进，无声时无需启动 FFT 或单独的动画线程。
        let millis = (elapsed - IDLE_AFTER).as_millis();
        let step = IDLE_FRAME_MS as u128;
        let period = 170 * (BANDS + 6) as u128;
        let head = (millis / step * step % period) as f32 / 170. - 1.5;
        std::array::from_fn(|i| {
            let d = ((head - i as f32) / 1.8).abs().min(1.);
            0.78 * (1. - d * d * (3. - 2. * d))
        })
    }

    pub(super) fn changed(&self, now: Instant) -> bool {
        self.drawn != self.frame(now)
    }

    pub(super) fn draw(&mut self, now: Instant) -> [f32; BANDS] {
        self.drawn = self.frame(now);
        self.drawn
    }
}

#[derive(Clone, Copy)]
enum Sample {
    F32,
    S16,
    S24,
    S32,
}

struct Format {
    channels: usize,
    stride: usize,
    rate: usize,
    kind: Sample,
}

impl Format {
    unsafe fn read(ptr: *const WAVEFORMATEX) -> Result<Self> {
        if ptr.is_null() {
            return Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into());
        }
        let f = unsafe { ptr.read_unaligned() };
        let channels = f.nChannels as usize;
        let stride = f.nBlockAlign as usize;
        let rate = f.nSamplesPerSec as usize;
        let subtype = match f.wFormatTag {
            1 => PCM,
            3 => FLOAT,
            0xfffe if f.cbSize >= 22 => unsafe {
                ptr.cast::<WAVEFORMATEXTENSIBLE>()
                    .read_unaligned()
                    .SubFormat
            },
            _ => return Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into()),
        };
        let kind = match (subtype, f.wBitsPerSample) {
            (FLOAT, 32) => Sample::F32,
            (PCM, 16) => Sample::S16,
            (PCM, 24) => Sample::S24,
            (PCM, 32) => Sample::S32,
            _ => return Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into()),
        };
        if !(1..=64).contains(&channels)
            || !(8000..=768000).contains(&rate)
            || stride != channels * f.wBitsPerSample as usize / 8
        {
            return Err(AUDCLNT_E_UNSUPPORTED_FORMAT.into());
        }
        Ok(Self {
            channels,
            stride,
            rate,
            kind,
        })
    }

    fn decode(&self, bytes: &[u8], fft: &mut Spectrum) {
        for frame in bytes.chunks_exact(self.stride) {
            let sum = match self.kind {
                Sample::F32 => frame
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|x| f32::from_le_bytes([x[0], x[1], x[2], x[3]]))
                    .sum::<f32>(),
                Sample::S16 => {
                    frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|x| i16::from_le_bytes([x[0], x[1]]) as f32)
                        .sum::<f32>()
                        / 32768.
                }
                Sample::S24 => {
                    frame
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .map(|x| i32::from_le_bytes([0, x[0], x[1], x[2]]) as f32)
                        .sum::<f32>()
                        / 2147483648.
                }
                Sample::S32 => {
                    frame
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|x| i32::from_le_bytes([x[0], x[1], x[2], x[3]]) as f32)
                        .sum::<f32>()
                        / 2147483648.
                }
            };
            fft.push(if sum.is_finite() {
                (sum / self.channels as f32).clamp(-4., 4.)
            } else {
                0.
            });
        }
    }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Loopback {
    capture: IAudioCaptureClient,
    client: IAudioClient,
    event: Option<Event>,
    format: Format,
    quiet_poll_ms: u64,
}

impl Drop for Loopback {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

impl Loopback {
    fn open(device: &IMMDevice, event_driven: bool) -> Result<Self> {
        unsafe {
            let event = if event_driven {
                Some(Event(CreateEventW(None, false, false, None)?))
            } else {
                None
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let ptr = client.GetMixFormat()?;
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
                | if event.is_some() {
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                } else {
                    0
                };
            let init = Format::read(ptr).and_then(|format| {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, ptr, None)?;
                Ok(format)
            });
            CoTaskMemFree(Some(ptr.cast()));
            let format = init?;
            let quiet_poll_ms = client.GetBufferSize().ok().map_or(18, |frames| {
                (500 * u64::from(frames) / format.rate as u64).clamp(6, 70)
            });
            if let Some(handle) = &event {
                client.SetEventHandle(handle.0)?;
            }
            let capture = client.GetService::<IAudioCaptureClient>()?;
            client.Start()?;
            Ok(Self {
                capture,
                client,
                event,
                format,
                quiet_poll_ms,
            })
        }
    }

    fn drain(&self, spectrum: &mut Spectrum) -> Result<bool> {
        let mut packet = false;
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut ptr, mut frames, mut flags) = (null_mut(), 0, 0);
                self.capture
                    .GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)?;
                if frames == 0 {
                    self.capture.ReleaseBuffer(0)?;
                    break;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !ptr.is_null() {
                    // WASAPI 保证缓冲区可读到 ReleaseBuffer，且每帧有 nBlockAlign 字节。
                    let data =
                        std::slice::from_raw_parts(ptr, frames as usize * self.format.stride);
                    self.format.decode(data, spectrum);
                } else {
                    spectrum.push_silence(frames as usize);
                }
                self.capture.ReleaseBuffer(frames)?;
                packet = true;
            }
        }
        Ok(packet)
    }
}

pub(super) fn run(rx: Receiver<()>, signal: Notify<()>, out: Shared<State>) {
    let mut consecutive_err = 0u32;
    while signal.strong_count() > 0 {
        let result = listen(&rx, &signal, &out);
        out.lock().unwrap().publish(SILENCE, Instant::now());
        let backoff = match result {
            Ok(()) => {
                consecutive_err = 0;
                150
            }
            Err(e) if e.code() == windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_INVALIDATED => {
                consecutive_err = consecutive_err.saturating_add(1);
                if consecutive_err <= 2 { 200 } else { 1500 }
            }
            Err(_) => {
                consecutive_err = consecutive_err.saturating_add(1);
                3000
            }
        };
        if !matches!(
            rx.recv_timeout(Duration::from_millis(backoff)),
            Err(RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
}

fn listen(rx: &Receiver<()>, signal: &Notify<()>, out: &Shared<State>) -> Result<()> {
    let devices = enumerator()?;
    let changed = Arc::new(AtomicBool::new(false));
    let watch: IMMNotificationClient = DeviceWatch(changed.clone()).into();
    let registered = unsafe { devices.RegisterEndpointNotificationCallback(&watch) }.is_ok();
    let result = (|| -> Result<()> {
        let (device, id) = output(&devices)?;
        let client = Loopback::open(&device, true).or_else(|_| Loopback::open(&device, false))?;
        let mut event = client.event.as_ref();
        let mut fft = Spectrum::new(client.format.rate);
        let mut probe = Instant::now();
        let mut last_packet = probe;
        while signal.strong_count() > 0 {
            if changed.swap(false, Ordering::Relaxed)
                || (!registered && probe.elapsed() >= Duration::from_secs(5))
            {
                if output(&devices)?.1 != id {
                    break;
                }
                probe = Instant::now();
            }
            let idle = fft.bands == SILENCE;
            let timed_out = if let Some(handle) = event {
                unsafe { WaitForSingleObject(handle.0, if idle { 250 } else { 24 }) == WAIT_TIMEOUT }
            } else {
                let interval = if idle {
                    client.quiet_poll_ms
                } else {
                    client.quiet_poll_ms.min(18)
                };
                if rx.recv_timeout(Duration::from_millis(interval))
                    == Err(RecvTimeoutError::Disconnected)
                {
                    break;
                }
                false
            };
            if last_packet.elapsed() >= NO_DATA && (fft.silent < N || fft.bands != SILENCE) {
                fft.reset();
                out.lock().unwrap().publish(SILENCE, Instant::now());
            }
            if client.drain(&mut fft)? {
                last_packet = Instant::now();
                if timed_out
                    && let Some(handle) = event
                    && unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_TIMEOUT
                {
                    // 个别驱动接受事件模式却不发送信号，回退到有界轮询。
                    event = None;
                }
                if fft.pending >= fft.hop {
                    fft.compute();
                    if !idle || fft.bands != SILENCE {
                        out.lock().unwrap().publish(fft.bands, Instant::now());
                    }
                }
            }
        }
        Ok(())
    })();
    if registered {
        let _ = unsafe { devices.UnregisterEndpointNotificationCallback(&watch) };
    }
    result
}

struct Spectrum {
    samples: [f32; N],
    window: [f32; N],
    bins: [(f32, f32); N],
    twiddle: [(f32, f32); N / 2],
    edges: [usize; BANDS + 1],
    bands: [f32; BANDS],
    index: usize,
    pending: usize,
    hop: usize,
    silent: usize,
    peak: f32,
    step: usize,
    count: usize,
    accum: f32,
}

impl Spectrum {
    fn new(rate: usize) -> Self {
        // 高采样率先合并到约 48kHz，使低音频段仍然有足够的频率分辨率。
        let step = (rate / 48000).max(1);
        let rate = rate / step;
        let max_hz = 15000f32.min(rate as f32 / 2.);
        let mut edges = [0; BANDS + 1];
        let mut next = 1;
        for (i, b) in edges.iter_mut().enumerate() {
            let hz = 40. * (max_hz / 40.).powf(i as f32 / BANDS as f32);
            *b = ((hz * N as f32 / rate as f32).round() as usize).clamp(next, N / 2);
            next = (*b + 1).min(N / 2);
        }
        Self {
            samples: [0.; N],
            bins: [(0., 0.); N],
            bands: [0.; BANDS],
            edges,
            window: std::array::from_fn(|i| 0.5 - 0.5 * (TAU * i as f32 / (N - 1) as f32).cos()),
            twiddle: std::array::from_fn(|i| (-TAU * i as f32 / N as f32).sin_cos()),
            index: 0,
            pending: 0,
            // 顶栏渲染上限 30Hz，对齐 FFT 步长并封顶 N 避免 88.2kHz 等采样率静音帧跨界无法归零。
            hop: (rate / 30).clamp(1, N),
            silent: N,
            peak: 0.,
            step,
            count: 0,
            accum: 0.,
        }
    }

    fn push(&mut self, value: f32) {
        self.accum += value;
        self.count += 1;
        if self.count < self.step {
            return;
        }
        let value = self.accum / self.step as f32;
        self.accum = 0.;
        self.count = 0;
        self.samples[self.index] = value;
        self.index = (self.index + 1) & (N - 1);
        self.pending += 1;
        self.silent = if value.abs() < 1e-5 {
            (self.silent + 1).min(N)
        } else {
            0
        };
    }

    fn push_silence(&mut self, frames: usize) {
        let total = self.count + frames;
        let samples = total / self.step;
        self.count = total % self.step;
        if samples == 0 {
            return;
        }
        self.accum = 0.;
        self.pending += samples;
        if self.silent >= N {
            self.index = (self.index + samples) & (N - 1);
            return;
        }
        if samples >= N {
            self.samples.fill(0.);
            self.index = 0;
            self.silent = N;
            return;
        }
        let first = samples.min(N - self.index);
        self.samples[self.index..self.index + first].fill(0.);
        if samples > first {
            self.samples[..samples - first].fill(0.);
        }
        self.index = (self.index + samples) & (N - 1);
        self.silent = (self.silent + samples).min(N);
    }

    fn reset(&mut self) {
        self.bands = SILENCE;
        self.samples.fill(0.);
        self.index = 0;
        self.pending = 0;
        self.silent = N;
        self.peak = 0.;
        self.count = 0;
        self.accum = 0.;
    }

    fn compute(&mut self) {
        self.pending = 0;
        if self.silent >= self.hop.min(N) {
            if self.silent < N || self.bands != SILENCE {
                self.reset();
            }
            return;
        }
        for i in 0..N {
            let j = i.reverse_bits() >> (usize::BITS - N.ilog2());
            self.bins[j] = (
                self.samples[(self.index + i) & (N - 1)] * self.window[i],
                0.,
            );
        }
        let mut len = 2;
        while len <= N {
            for chunk in self.bins.chunks_exact_mut(len) {
                let (left, right) = chunk.split_at_mut(len / 2);
                for (k, (a, b)) in left.iter_mut().zip(right).enumerate() {
                    let (sin, cos) = self.twiddle[k * (N / len)];
                    let re = cos * b.0 - sin * b.1;
                    let im = cos * b.1 + sin * b.0;
                    *b = (a.0 - re, a.1 - im);
                    a.0 += re;
                    a.1 += im;
                }
            }
            len *= 2;
        }
        let mut levels = [0.; BANDS];
        self.peak *= 0.988;
        for (i, v) in levels.iter_mut().enumerate() {
            let max = self.bins[self.edges[i]..self.edges[i + 1]]
                .iter()
                .map(|(re, im)| re * re + im * im)
                .fold(0f32, f32::max);
            *v = max.sqrt() / (N as f32 / 4.);
            self.peak = self.peak.max(*v);
        }
        for (i, v) in self.bands.iter_mut().enumerate() {
            let gain = 1. + 0.6 * i as f32 / (BANDS - 1) as f32;
            let next = ((levels[i] / self.peak.max(0.004)).powf(0.6) * gain).min(1.);
            *v = next.max(*v * 0.65 + next * 0.35);
            if *v < 0.001 {
                *v = 0.
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_a_panel_does_not_consume_the_final_zero_frame() {
        use crate::audio::{Audio, Worker};
        use std::sync::{Arc, Mutex, mpsc};
        let (tx, _rx) = mpsc::channel();
        let mut audio = Audio::start();
        audio.spectrum = Some(Worker {
            tx: Arc::new(tx),
            state: Arc::new(Mutex::new(State {
                drawn: [0.6; BANDS],
                ..Default::default()
            })),
        });
        assert_eq!(audio.snapshot().bands, SILENCE);
        assert!(audio.spectrum_frame());
        assert_eq!(audio.bar_snapshot().bands, SILENCE);
        assert!(!audio.spectrum_frame());
    }

    #[test]
    fn missing_packets_emit_one_final_zero_frame_before_sleep() {
        let mut state = State::default();
        let start = state.last_sound;
        state.publish([0.8; BANDS], start);
        assert_eq!(state.interval(start), Some(33));
        assert_eq!(state.draw(start), [0.8; BANDS]);
        let stale = start + NO_DATA;
        assert!(state.changed(stale));
        assert_eq!(state.interval(stale), Some(33));
        assert_eq!(state.draw(stale), SILENCE);
        assert!(!state.changed(stale));
        assert_eq!(state.interval(stale), None);
    }

    #[test]
    fn silent_packets_do_not_delay_idle_wave_and_sound_interrupts_it() {
        let mut state = State::default();
        let start = state.last_sound;
        state.publish([0.8; BANDS], start);
        state.draw(start);
        let stop = start + Duration::from_millis(23);
        state.publish(SILENCE, stop);
        assert!(state.changed(stop));
        assert_eq!(state.draw(stop), SILENCE);
        let idle = start + Duration::from_secs(30);
        state.publish(SILENCE, idle - Duration::from_millis(1));
        assert_eq!(state.interval(idle - Duration::from_millis(1)), None);
        assert_eq!(state.interval(idle), Some(67));
        let first = state.draw(idle);
        assert_ne!(first, SILENCE);
        let later = idle + Duration::from_millis(370);
        assert_ne!(state.draw(later), first);
        state.publish([0.2; BANDS], later);
        assert_eq!(state.interval(later), Some(33));
        assert_eq!(state.draw(later), [0.2; BANDS]);
        assert_eq!(state.frame(later + Duration::from_secs(29)), SILENCE);
        state.set_idle_animation(false);
        assert_eq!(state.draw(later + Duration::from_secs(31)), SILENCE);
        assert_eq!(state.interval(later + Duration::from_secs(31)), None);
    }

    #[test]
    fn tones_peak_in_their_frequency_band_and_reset_on_a_silent_hop() {
        // 仅在内存生成测试样本，绝不向音频端点输出。
        for rate in [44100, 48000, 96000, 192000] {
            for hz in [440., 1000., 6000.] {
                let mut fft = Spectrum::new(rate);
                for i in 0..N * fft.step {
                    fft.push(0.3 * (TAU * hz * i as f32 / rate as f32).sin())
                }
                fft.compute();
                let bin = (N as f32 * hz * fft.step as f32 / rate as f32).round() as usize;
                let band = fft
                    .edges
                    .windows(2)
                    .position(|edge| edge[0] <= bin && bin < edge[1])
                    .unwrap();
                assert!(fft.bands[band] > 0.96);
                assert!(fft.bands.iter().all(|x| (0.0..=1.0).contains(x)));
                for _ in 0..fft.hop * fft.step {
                    fft.push(0.)
                }
                fft.compute();
                assert_eq!(fft.bands, SILENCE);
                assert_eq!(fft.samples, [0.; N]);
                assert_eq!(fft.peak, 0.);
            }
        }
    }

    #[test]
    fn pcm24_downmix_and_invalid_format() {
        let mut fft = Spectrum::new(48000);
        let format = Format {
            channels: 2,
            stride: 6,
            rate: 48000,
            kind: Sample::S24,
        };
        format.decode(&[0, 0, 0x80, 0, 0, 0, 0, 0, 0x40, 0, 0, 0x40], &mut fft);
        assert_eq!(fft.samples[..2], [-0.5, 0.5]);
        let f = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nBlockAlign: 2,
            wBitsPerSample: 32,
            ..Default::default()
        };
        assert!(unsafe { Format::read(&f) }.is_err());
    }
}
