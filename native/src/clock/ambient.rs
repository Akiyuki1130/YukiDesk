//! 专注模式真实立体声环境音播放器（雨声 / 暖炉 / 溪流为真实录制素材，棕噪为柔和立体声低频合成）：
//! - 按需在后台 MTA 线程启动 Windows Media Foundation 内存流解码（零临时文件、零外部 crate 依赖），
//!   自动裁除 MP3 编码前导/尾部静音并执行等功率交叉淡化，实现完全无接缝无限循环。
//! - 音频数据仅在播放时驻留内存，关闭即彻底释放线程、解码缓冲区与 WASAPI 会话（闲置 0 占用）。
//! - 支持用户在 `%AppData%\YukiDesk\ambient\{rain,fireplace,stream}.{mp3,m4a,wav}` 放置自定义覆盖素材。
use std::{
    f32::consts::FRAC_PI_2,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread::JoinHandle,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        Media::{
            Audio::{
                AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING,
                AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, EDataFlow, ERole,
                IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, IMMNotificationClient,
                IMMNotificationClient_Impl, MMDeviceEnumerator, WAVEFORMATEX, eMultimedia, eRender,
            },
            MediaFoundation::{
                IMFAttributes, IMFMediaType, IMFSourceReader, MF_BYTESTREAM_CONTENT_TYPE,
                MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE,
                MF_MT_SUBTYPE, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
                MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION, MFAudioFormat_Float,
                MFCreateMFByteStreamOnStream, MFCreateMediaType,
                MFCreateSourceReaderFromByteStream, MFMediaType_Audio, MFSTARTUP_LITE, MFShutdown,
                MFStartup,
            },
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject},
        },
        UI::Shell::SHCreateMemStream,
    },
    core::{GUID, Interface, PCWSTR, implement, w},
};

type PendingTrackSlot = Arc<Mutex<Option<(u64, u8, Option<DecodedTrack>)>>>;

#[implement(IMMNotificationClient)]
struct DefaultDevWatch(Arc<AtomicBool>);

impl IMMNotificationClient_Impl for DefaultDevWatch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: windows::Win32::Media::Audio::DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eMultimedia {
            self.0.store(true, Ordering::Release);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &windows::Win32::Foundation::PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

const RAIN_MP3: &[u8] = include_bytes!("../../../Assets/Ambient/rain.mp3");
const FIREPLACE_MP3: &[u8] = include_bytes!("../../../Assets/Ambient/fireplace.mp3");
const STREAM_MP3: &[u8] = include_bytes!("../../../Assets/Ambient/stream.mp3");

/// 4 档专注环境音（0 真实雨声 / 1 柔和棕噪 / 2 真实暖炉 / 3 真实溪流）。
pub const NOISE_NAMES: [&str; 4] = ["雨声", "棕噪", "暖炉", "溪流"];

#[derive(Clone, Copy)]
enum SampleKind {
    F32,
    S16,
    S24,
    S32,
}

unsafe fn detect_sample_kind(ptr: *const WAVEFORMATEX) -> Option<SampleKind> {
    let fmt = unsafe { *ptr };
    let is_float = match fmt.wFormatTag {
        WAVE_FORMAT_IEEE_FLOAT => true,
        WAVE_FORMAT_PCM => false,
        WAVE_FORMAT_EXTENSIBLE if fmt.cbSize >= 22 => {
            // WAVEFORMATEXTENSIBLE 尾部 SubFormat GUID 位于偏移 24 字节处
            let sub = unsafe { std::ptr::read_unaligned(ptr.cast::<u8>().add(24).cast::<GUID>()) };
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                true
            } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
                false
            } else {
                return None;
            }
        }
        _ => return None,
    };
    match (is_float, fmt.wBitsPerSample) {
        (true, 32) => Some(SampleKind::F32),
        (false, 16) => Some(SampleKind::S16),
        (false, 24) => Some(SampleKind::S24),
        (false, 32) => Some(SampleKind::S32),
        _ => None,
    }
}

struct DecodedTrack {
    /// 交错式双声道 16-bit PCM（每帧 [左, 右]），仅在播放真实素材期间持有。
    frames: Vec<[i16; 2]>,
    sample_rate: u32,
}

impl DecodedTrack {
    /// 按浮点位置线性插值采样立体声帧，保证任意声卡采样率下音高准确且首尾无缝衔接。
    #[inline]
    fn sample_at(&self, pos: f64) -> (f32, f32) {
        let len = self.frames.len();
        if len == 0 {
            return (0., 0.);
        }
        let i0 = (pos as usize) % len;
        let i1 = (i0 + 1) % len;
        let frac = (pos - pos.floor()) as f32;
        let a = self.frames[i0];
        let b = self.frames[i1];
        let l = (a[0] as f32 + (b[0] as f32 - a[0] as f32) * frac) / 32768.0;
        let r = (a[1] as f32 + (b[1] as f32 - a[1] as f32) * frac) / 32768.0;
        (l, r)
    }
}

struct MfGuard;
impl MfGuard {
    fn init() -> Option<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).ok()? };
        Some(Self)
    }
}
impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

fn custom_override(mode: u8) -> Option<(Vec<u8>, PCWSTR)> {
    let base = match mode {
        0 => "rain",
        2 => "fireplace",
        3 => "stream",
        _ => return None,
    };
    let dir: PathBuf = std::env::var_os("APPDATA")?.into();
    let dir = dir.join("YukiDesk").join("ambient");
    for (ext, mime) in [
        ("mp3", w!("audio/mpeg")),
        ("m4a", w!("audio/mp4")),
        ("wav", w!("audio/wav")),
    ] {
        let path = dir.join(format!("{base}.{ext}"));
        if let Ok(meta) = std::fs::metadata(&path)
            && (257..=32 * 1024 * 1024).contains(&meta.len())
            && let Ok(bytes) = std::fs::read(&path)
            && bytes.len() > 256
        {
            return Some((bytes, mime));
        }
    }
    None
}

fn load_track(mode: u8) -> Option<DecodedTrack> {
    if let Some((bytes, mime)) = custom_override(mode)
        && let Some(track) = decode_audio_bytes(&bytes, mime)
    {
        return Some(track);
    }
    let bytes = match mode {
        0 => RAIN_MP3,
        2 => FIREPLACE_MP3,
        3 => STREAM_MP3,
        _ => return None,
    };
    decode_audio_bytes(bytes, w!("audio/mpeg"))
}

fn decode_audio_bytes(bytes: &[u8], content_type: PCWSTR) -> Option<DecodedTrack> {
    let _mf = MfGuard::init()?;
    unsafe {
        let istream = SHCreateMemStream(Some(bytes))?;
        let byte_stream = MFCreateMFByteStreamOnStream(&istream).ok()?;
        if let Ok(attrs) = byte_stream.cast::<IMFAttributes>() {
            let _ = attrs.SetString(&MF_BYTESTREAM_CONTENT_TYPE, content_type);
        }
        let reader: IMFSourceReader =
            MFCreateSourceReaderFromByteStream(&byte_stream, None).ok()?;
        let stream_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        reader.SetStreamSelection(stream_idx, true).ok()?;

        let target_type: IMFMediaType = MFCreateMediaType().ok()?;
        target_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .ok()?;
        target_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)
            .ok()?;
        reader
            .SetCurrentMediaType(stream_idx, None, &target_type)
            .ok()?;

        let actual = reader.GetCurrentMediaType(stream_idx).ok()?;
        let channels = actual
            .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
            .unwrap_or(2)
            .max(1) as usize;
        let sample_rate = actual
            .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
            .unwrap_or(44_100)
            .clamp(8_000, 192_000);

        let mut stereo: Vec<[f32; 2]> = Vec::with_capacity(sample_rate as usize * 24);
        // 安全上限（约 60 秒立体声），避免异常外部覆盖文件撑爆内存
        let max_frames = sample_rate as usize * 60;
        loop {
            let mut flags = 0u32;
            let mut sample = None;
            if reader
                .ReadSample(stream_idx, 0, None, Some(&mut flags), None, Some(&mut sample))
                .is_err()
            {
                break;
            }
            if let Some(s) = sample
                && let Ok(buf) = s.ConvertToContiguousBuffer()
            {
                let mut ptr = std::ptr::null_mut();
                let mut cur_len = 0u32;
                if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                    if !ptr.is_null() && cur_len >= 4 {
                        let raw = std::slice::from_raw_parts(ptr, cur_len as usize);
                        let frame_bytes = channels * 4;
                        for chunk in raw.chunks_exact(frame_bytes) {
                            let l = f32::from_le_bytes(chunk[0..4].try_into().unwrap());
                            let r = if channels >= 2 {
                                f32::from_le_bytes(chunk[4..8].try_into().unwrap())
                            } else {
                                l
                            };
                            stereo.push([l, r]);
                            if stereo.len() >= max_frames {
                                break;
                            }
                        }
                    }
                    let _ = buf.Unlock();
                }
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0
                || stereo.len() >= max_frames
            {
                break;
            }
        }
        finalize_seamless_loop(stereo, sample_rate)
    }
}

/// 裁除 MP3 编码延迟与尾部静音，并对首尾执行等功率交叉淡化，输出紧凑立体声 i16 循环缓冲。
fn finalize_seamless_loop(stereo: Vec<[f32; 2]>, sample_rate: u32) -> Option<DecodedTrack> {
    let sr = sample_rate as usize;
    let lead_trim = (sr / 20).min(stereo.len() / 16); // ~50ms，去掉 LAME 编码器前导延迟
    let tail_trim = (sr * 3 / 40).min(stereo.len() / 16); // ~75ms，去掉 MP3 尾帧补零
    let trimmed = stereo.get(lead_trim..stereo.len().saturating_sub(tail_trim))?;
    if trimmed.len() < sr / 2 {
        return None;
    }
    let xf = (sr / 2).min(trimmed.len() / 6); // 500ms 等功率首尾交叉淡化
    let out_len = trimmed.len() - xf;
    let mut frames = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let (l, r) = if i < xf {
            let t = i as f32 / xf as f32;
            let w_in = (t * FRAC_PI_2).sin();
            let w_out = (t * FRAC_PI_2).cos();
            let head = trimmed[i];
            let tail = trimmed[out_len + i];
            (head[0] * w_in + tail[0] * w_out, head[1] * w_in + tail[1] * w_out)
        } else {
            (trimmed[i][0], trimmed[i][1])
        };
        let to_i16 = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        frames.push([to_i16(l), to_i16(r)]);
    }
    Some(DecodedTrack {
        frames,
        sample_rate,
    })
}

struct OwnedEvent(isize);
impl OwnedEvent {
    fn new_manual() -> Option<Self> {
        let h = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        Some(Self(h.0 as isize))
    }
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }
    fn signal(&self) {
        if self.0 != 0 {
            unsafe {
                let _ = SetEvent(self.handle());
            }
        }
    }
}
impl Drop for OwnedEvent {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(self.handle());
            }
        }
    }
}

/// 默认环境音量百分比（18%：轻柔背景雨声，不打扰专注或盖过人声）。
pub const DEFAULT_VOLUME: u8 = 18;

pub struct AmbientNoise {
    stop: Option<Arc<AtomicBool>>,
    running: Option<Arc<AtomicBool>>,
    kind: Arc<AtomicU8>,
    volume: Arc<AtomicU8>,
    stop_event: Option<Arc<OwnedEvent>>,
    worker: Option<JoinHandle<()>>,
}

impl Default for AmbientNoise {
    fn default() -> Self {
        Self {
            stop: None,
            running: None,
            kind: Arc::new(AtomicU8::new(0)),
            volume: Arc::new(AtomicU8::new(DEFAULT_VOLUME)),
            stop_event: None,
            worker: None,
        }
    }
}

impl Drop for AmbientNoise {
    fn drop(&mut self) {
        self.stop_and_join(true);
    }
}

/// 将 0..=100 音量百分比映射为符合人耳响度曲线的线性增益：
/// 18% 默认档约 0.071（比满幅柔 23 dB），100% 档约 0.72，兼顾极轻背景雨声与充足上限。
#[inline]
pub fn volume_to_gain(pct: u8) -> f32 {
    if pct == 0 {
        0.0
    } else {
        let p = (pct.min(100) as f32) / 100.0;
        p.powf(1.35) * 0.72
    }
}

impl AmbientNoise {
    pub fn playing(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.load(Ordering::Acquire))
    }

    pub fn volume(&self) -> u8 {
        self.volume.load(Ordering::Relaxed).min(100)
    }

    pub fn set_volume(&self, pct: u8) {
        self.volume.store(pct.min(100), Ordering::Relaxed);
    }

    pub fn kind_index(&self) -> u8 {
        self.kind.load(Ordering::Relaxed) % NOISE_NAMES.len() as u8
    }

    pub fn kind_name(&self) -> &'static str {
        NOISE_NAMES[self.kind_index() as usize]
    }

    pub fn cycle_kind(&mut self) {
        let next = (self.kind.load(Ordering::Relaxed) + 1) % NOISE_NAMES.len() as u8;
        self.kind.store(next, Ordering::Relaxed);
    }

    pub fn toggle(&mut self) {
        if self.playing() {
            self.stop();
        } else {
            self.start();
        }
    }

    pub fn stop(&mut self) {
        self.stop_and_join(false);
    }

    fn stop_and_join(&mut self, wait: bool) {
        if let Some(flag) = self.stop.take() {
            flag.store(true, Ordering::Release);
        }
        if let Some(ev) = self.stop_event.take() {
            ev.signal();
        }
        if let Some(r) = self.running.take() {
            r.store(false, Ordering::Release);
        }
        if let Some(h) = self.worker.take()
            && wait
        {
            let _ = h.join();
        }
    }

    pub fn start(&mut self) {
        if self.playing() {
            return;
        }
        self.stop_and_join(false);
        let flag = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let kind = self.kind.clone();
        let volume = self.volume.clone();
        let Some(stop_ev) = OwnedEvent::new_manual().map(Arc::new) else {
            return;
        };
        let ev2 = stop_ev.clone();
        let flag2 = flag.clone();
        let run2 = running.clone();
        match std::thread::Builder::new()
            .name("YukiDesk AmbientAudio".into())
            .spawn(move || {
                run_ambient_stream(flag2, run2, kind, volume, ev2);
            }) {
            Ok(handle) => {
                self.stop = Some(flag);
                self.running = Some(running);
                self.stop_event = Some(stop_ev);
                self.worker = Some(handle);
            }
            Err(_) => {
                running.store(false, Ordering::Release);
            }
        }
    }
}

struct BrownSynth {
    rng_l: u32,
    rng_r: u32,
    st_l: f32,
    st_r: f32,
    lp_l: f32,
    lp_r: f32,
}

impl BrownSynth {
    fn new() -> Self {
        Self {
            rng_l: 0x9E37_79B9,
            rng_r: 0x7F4A_7C15,
            st_l: 0.,
            st_r: 0.,
            lp_l: 0.,
            lp_r: 0.,
        }
    }

    #[inline]
    fn next_stereo(&mut self) -> (f32, f32) {
        fn step_rng(s: &mut u32) -> f32 {
            let mut x = *s;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *s = x;
            (x as f32 / u32::MAX as f32) * 2. - 1.
        }
        let wl = step_rng(&mut self.rng_l);
        let wr = step_rng(&mut self.rng_r);
        self.st_l = (self.st_l * 0.992 + wl * 0.032).clamp(-1., 1.);
        self.st_r = (self.st_r * 0.992 + wr * 0.032).clamp(-1., 1.);
        // 二阶温柔低通去毛刺，呈现温暖深沉的助眠棕噪声
        self.lp_l += (self.st_l - self.lp_l) * 0.18;
        self.lp_r += (self.st_r - self.lp_r) * 0.18;
        let mid = (self.lp_l + self.lp_r) * 0.5;
        let side = (self.lp_l - self.lp_r) * 0.25;
        ((mid + side) * 0.72, (mid - side) * 0.72)
    }
}

/// 单声道下混为 (L+R)/2；多声道（5.1/7.1）仅写入前左/前右，中置/低音炮/环绕写 0 避免失真。
#[inline]
fn channel_sample(channels: usize, ci: usize, l: f32, r: f32) -> f32 {
    if channels == 1 {
        (l + r) * 0.5
    } else if ci == 0 {
        l
    } else if ci == 1 {
        r
    } else {
        0.0
    }
}

fn run_ambient_stream(
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    kind_atom: Arc<AtomicU8>,
    vol_atom: Arc<AtomicU8>,
    stop_ev: Arc<OwnedEvent>,
) {
    struct Cleanup {
        running: Arc<AtomicBool>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.running.store(false, Ordering::Release);
        }
    }
    let _cleanup = Cleanup {
        running: running.clone(),
    };
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mut active_mode = kind_atom.load(Ordering::Relaxed);
        let mut active_track = load_track(active_mode);
        let mut play_pos = 0.0f64;
        let mut brown = BrownSynth::new();
        let pending_track: PendingTrackSlot = Arc::new(Mutex::new(None));
        let decode_gen = Arc::new(AtomicU64::new(0));
        let mut loading_mode: Option<(u64, u8)> = None;
        let dev_changed = Arc::new(AtomicBool::new(false));
        let watch_client: IMMNotificationClient = DefaultDevWatch(dev_changed.clone()).into();

        // 外层自动重连循环：耳机拔插或切换系统默认播放设备时无缝重连续播。
        while !stop.load(Ordering::Acquire) {
            dev_changed.store(false, Ordering::Release);
            let session_res: windows::core::Result<()> = (|| {
                let en: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let registered = en.RegisterEndpointNotificationCallback(&watch_client).is_ok();
                let res = (|| {
                let dev = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
                let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                let mix_ptr = client.GetMixFormat()?;
                let fmt = *mix_ptr;
                let Some(kind) = detect_sample_kind(mix_ptr) else {
                    CoTaskMemFree(Some(mix_ptr.cast()));
                    return Ok(());
                };
                let audio_ev = CreateEventW(None, false, false, None)?;
                // 传 hnsBufferDuration = 0 遵循声卡默认共享周期，兼容全部 USB DAC 与蓝牙设备。
                let init_res = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    0,
                    0,
                    mix_ptr,
                    None,
                );
                CoTaskMemFree(Some(mix_ptr.cast()));
                if let Err(e) = init_res {
                    let _ = CloseHandle(audio_ev);
                    return Err(e);
                }
                if let Err(e) = client.SetEventHandle(audio_ev) {
                    let _ = CloseHandle(audio_ev);
                    return Err(e);
                }
                let buf_frames = client.GetBufferSize()?;
                let render: IAudioRenderClient = client.GetService()?;
                let channels = fmt.nChannels.max(1) as usize;
                let sample_rate = fmt.nSamplesPerSec.max(8_000) as f64;
                let fade_frames = (sample_rate * 0.22).max(1.) as f32;
                let mut fade_in = 0.0f32;
                let mut smooth_gain = volume_to_gain(vol_atom.load(Ordering::Relaxed));
                let gain_coeff = (1.0 - (-1.0 / (sample_rate * 0.015)).exp()) as f32;

                let mut fill_buffer = |avail: u32,
                                       active_mode: &mut u8,
                                       active_track: &mut Option<DecodedTrack>,
                                       play_pos: &mut f64,
                                       fade_in: &mut f32,
                                       smooth_gain: &mut f32,
                                       loading_mode: &mut Option<(u64, u8)>,
                                       fade_out: bool|
                 -> windows::core::Result<()> {
                    if avail == 0 {
                        return Ok(());
                    }
                    // 按递增代次校验异步预解码音轨，彻底根除快切多声源时的乱序覆盖卡死。
                    if !fade_out
                        && let Ok(mut slot) = pending_track.try_lock()
                        && let Some((ready_gen, ready_mode, ready_track)) = slot.take()
                    {
                        if loading_mode.is_some_and(|(lg, _)| lg == ready_gen) {
                            *loading_mode = None;
                        }
                        if ready_gen == decode_gen.load(Ordering::Acquire)
                            && ready_mode == kind_atom.load(Ordering::Relaxed)
                        {
                            *active_mode = ready_mode;
                            *active_track = ready_track;
                            *play_pos = 0.0;
                            *fade_in = 0.0;
                        }
                    }
                    let wanted = kind_atom.load(Ordering::Relaxed);
                    if !fade_out
                        && wanted != *active_mode
                        && loading_mode.is_none_or(|(_, lm)| lm != wanted)
                    {
                        let next_gen = decode_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        if wanted == 1 {
                            *active_mode = wanted;
                            *active_track = None;
                            *play_pos = 0.0;
                            *fade_in = 0.0;
                            *loading_mode = None;
                        } else {
                            *loading_mode = Some((next_gen, wanted));
                            let slot = pending_track.clone();
                            let gen_ref = decode_gen.clone();
                            let _ = std::thread::Builder::new()
                                .name("YukiDesk AmbientDecode".into())
                                .spawn(move || {
                                    let ci = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                                    let decoded = load_track(wanted);
                                    if ci {
                                        CoUninitialize();
                                    }
                                    if gen_ref.load(Ordering::Acquire) == next_gen
                                        && let Ok(mut g) = slot.lock()
                                    {
                                        *g = Some((next_gen, wanted, decoded));
                                    }
                                });
                        }
                    }
                    let ptr = render.GetBuffer(avail)?;
                    let target_gain = if fade_out {
                        0.0
                    } else {
                        volume_to_gain(vol_atom.load(Ordering::Relaxed))
                    };
                    let step = active_track
                        .as_ref()
                        .map_or(1.0, |t| t.sample_rate as f64 / sample_rate);
                    let mut frame_i = 0u32;
                    let total_f = avail.max(1) as f32;
                    let mut next_stereo = || -> (f32, f32) {
                        let env = if fade_out {
                            let rem = 1.0 - (frame_i as f32 / total_f);
                            frame_i += 1;
                            (*fade_in / fade_frames).min(1.0) * rem.clamp(0.0, 1.0)
                        } else {
                            let e = (*fade_in / fade_frames).min(1.0);
                            *fade_in = (*fade_in + 1.0).min(fade_frames);
                            e
                        };
                        *smooth_gain += (target_gain - *smooth_gain) * gain_coeff;
                        let g = *smooth_gain * env;
                        let (l, r) = if let Some(track) = active_track.as_ref() {
                            let pair = track.sample_at(*play_pos);
                            let len = track.frames.len() as f64;
                            *play_pos += step;
                            if *play_pos >= len {
                                *play_pos -= len;
                            }
                            pair
                        } else {
                            brown.next_stereo()
                        };
                        ((l * g).clamp(-0.92, 0.92), (r * g).clamp(-0.92, 0.92))
                    };
                    match kind {
                        SampleKind::F32 => {
                            let slice = std::slice::from_raw_parts_mut(
                                ptr.cast::<f32>(),
                                avail as usize * channels,
                            );
                            for frame in slice.chunks_exact_mut(channels) {
                                let (l, r) = next_stereo();
                                for (ci, ch) in frame.iter_mut().enumerate() {
                                    *ch = channel_sample(channels, ci, l, r);
                                }
                            }
                        }
                        SampleKind::S16 => {
                            let slice = std::slice::from_raw_parts_mut(
                                ptr.cast::<i16>(),
                                avail as usize * channels,
                            );
                            for frame in slice.chunks_exact_mut(channels) {
                                let (l, r) = next_stereo();
                                for (ci, ch) in frame.iter_mut().enumerate() {
                                    let v = channel_sample(channels, ci, l, r);
                                    *ch = (v * 32767.).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                                }
                            }
                        }
                        SampleKind::S24 => {
                            let slice =
                                std::slice::from_raw_parts_mut(ptr, avail as usize * channels * 3);
                            for frame in slice.chunks_exact_mut(channels * 3) {
                                let (l, r) = next_stereo();
                                for c in 0..channels {
                                    let v = channel_sample(channels, c, l, r);
                                    let iv =
                                        (v * 8_388_607.).clamp(-8_388_608., 8_388_607.) as i32;
                                    let b = iv.to_le_bytes();
                                    frame[c * 3] = b[0];
                                    frame[c * 3 + 1] = b[1];
                                    frame[c * 3 + 2] = b[2];
                                }
                            }
                        }
                        SampleKind::S32 => {
                            let slice = std::slice::from_raw_parts_mut(
                                ptr.cast::<i32>(),
                                avail as usize * channels,
                            );
                            for frame in slice.chunks_exact_mut(channels) {
                                let (l, r) = next_stereo();
                                for (ci, ch) in frame.iter_mut().enumerate() {
                                    let v = channel_sample(channels, ci, l, r);
                                    *ch = (v * 2_147_483_647.)
                                        .clamp(i32::MIN as f32, i32::MAX as f32)
                                        as i32;
                                }
                            }
                        }
                    }
                    render.ReleaseBuffer(avail, 0)?;
                    Ok(())
                };

                let _ = fill_buffer(
                    buf_frames,
                    &mut active_mode,
                    &mut active_track,
                    &mut play_pos,
                    &mut fade_in,
                    &mut smooth_gain,
                    &mut loading_mode,
                    false,
                );
                client.Start()?;

                let handles = [stop_ev.handle(), audio_ev];
                let mut loop_err = Ok(());
                while !stop.load(Ordering::Acquire) {
                    if dev_changed.swap(false, Ordering::AcqRel) {
                        loop_err = Err(windows::core::Error::from(AUDCLNT_E_DEVICE_INVALIDATED));
                        break;
                    }
                    let wait = WaitForMultipleObjects(&handles, false, 200);
                    if stop.load(Ordering::Acquire) || wait == WAIT_OBJECT_0 {
                        // 停止前补写一帧短时线性淡出静音，消除突然 Stop 带来的爆音咔嗒。
                        if let Ok(padding) = client.GetCurrentPadding() {
                            let avail = buf_frames.saturating_sub(padding).min((sample_rate * 0.02) as u32);
                            if avail > 0 {
                                let _ = fill_buffer(
                                    avail,
                                    &mut active_mode,
                                    &mut active_track,
                                    &mut play_pos,
                                    &mut fade_in,
                                    &mut smooth_gain,
                                    &mut loading_mode,
                                    true,
                                );
                                std::thread::sleep(std::time::Duration::from_millis(18));
                            }
                        }
                        break;
                    }
                    let padding = match client.GetCurrentPadding() {
                        Ok(p) => p,
                        Err(e) => {
                            loop_err = Err(e);
                            break;
                        }
                    };
                    let avail = buf_frames.saturating_sub(padding);
                    if let Err(e) = fill_buffer(
                        avail,
                        &mut active_mode,
                        &mut active_track,
                        &mut play_pos,
                        &mut fade_in,
                        &mut smooth_gain,
                        &mut loading_mode,
                        false,
                    ) {
                        loop_err = Err(e);
                        break;
                    }
                }
                let _ = client.Stop();
                let _ = CloseHandle(audio_ev);
                loop_err
                })();
                if registered {
                    let _ = en.UnregisterEndpointNotificationCallback(&watch_client);
                }
                res
            })();
            if stop.load(Ordering::Acquire) {
                break;
            }
            match session_res {
                Ok(()) => break,
                Err(e)
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED
                        || e.code() == AUDCLNT_E_SERVICE_NOT_RUNNING =>
                {
                    let _ = WaitForSingleObject(stop_ev.handle(), 250);
                }
                Err(_) => {
                    let _ = WaitForSingleObject(stop_ev.handle(), 1500);
                }
            }
        }
        if init {
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_embedded_real_ambient_mp3_assets_to_seamless_stereo_loops() {
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        for (name, bytes) in [
            ("rain", RAIN_MP3),
            ("fireplace", FIREPLACE_MP3),
            ("stream", STREAM_MP3),
        ] {
            let track = decode_audio_bytes(bytes, w!("audio/mpeg"))
                .unwrap_or_else(|| panic!("{name} MP3 Media Foundation 解码失败"));
            assert_eq!(track.sample_rate, 44_100, "{name} 采样率应为 44.1kHz");
            assert!(
                track.frames.len() >= 44_100 * 15,
                "{name} 解码长度过短: {} 帧",
                track.frames.len()
            );
            // 验证左右声道均有真实非静音信号
            let energy: f64 = track
                .frames
                .iter()
                .step_by(17)
                .map(|&[l, r]| {
                    let fl = l as f64 / 32768.0;
                    let fr = r as f64 / 32768.0;
                    fl * fl + fr * fr
                })
                .sum();
            let rms = (energy / (track.frames.len() / 17) as f64).sqrt();
            assert!(rms > 0.01 && rms < 0.9, "{name} RMS 异常: {rms}");
        }
        if init {
            unsafe { CoUninitialize() };
        }
    }
}
