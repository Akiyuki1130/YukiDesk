//! SMTC 会话、来源和时间线。进度按单调时钟外推，绘制无需跨进程调用。
use super::{Cover, Notify, Shared, Snapshot, notify};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::Imaging::*,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Props,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
    },
    Win32::UI::Input::KeyboardAndMouse::*,
    core::Result,
};

pub(super) enum Command {
    Sessions,
    Metadata,
    Progress,
    Preferred(String),
    Control(i32),
    Seek(u64, f64),
}

#[derive(Default)]
struct Timeline {
    playing: bool,
    rate: f64,
    observed: Option<Instant>,
    start: f64,
    duration: f64,
    position: f64,
    from: f64,
    to: f64,
    seekable: bool,
}

const TICKS: f64 = 10_000_000.;
const UNIX_START: f64 = 11_644_473_600.;

impl Timeline {
    fn read(session: &Session) -> Result<Self> {
        let playback = session.GetPlaybackInfo()?;
        let playing = playback.PlaybackStatus()? == Playback::Playing;
        let rate = playback
            .PlaybackRate()
            .and_then(|r| r.Value())
            .ok()
            .filter(|x| x.is_finite() && *x > 0. && *x <= 16.)
            .unwrap_or(1.);
        let Ok(info) = session.GetTimelineProperties() else {
            return Ok(Self {
                playing,
                ..Default::default()
            });
        };
        let start = info.StartTime()?.Duration.max(0) as f64 / TICKS;
        let duration = (info.EndTime()?.Duration as f64 / TICKS - start).max(0.);
        let updated =
            info.LastUpdatedTime().unwrap_or_default().UniversalTime as f64 / TICKS - UNIX_START;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let elapsed = if playing && updated > 0. && updated < now {
            (now - updated) * rate
        } else {
            0.
        };
        let relative = |ticks: i64| (ticks as f64 / TICKS - start).clamp(0., duration);
        let position =
            (info.Position()?.Duration as f64 / TICKS + elapsed - start).clamp(0., duration);
        let from = relative(info.MinSeekTime().unwrap_or_default().Duration);
        let to = relative(info.MaxSeekTime().unwrap_or_default().Duration);
        let seekable = to > from
            && playback
                .Controls()
                .and_then(|c| c.IsPlaybackPositionEnabled())
                .unwrap_or(false);
        Ok(Self {
            playing,
            rate,
            observed: Some(Instant::now()),
            start,
            duration,
            position,
            from,
            to,
            seekable,
        })
    }

    fn position(&self) -> f64 {
        let elapsed = if self.playing {
            self.observed
                .map_or(0., |t| t.elapsed().as_secs_f64() * self.rate)
        } else {
            0.
        };
        (self.position + elapsed).clamp(0., self.duration)
    }

    fn target(&self, position: f64) -> Option<i64> {
        if !self.seekable || self.from >= self.to || !position.is_finite() {
            return None;
        }
        Some(((self.start + position.clamp(self.from, self.to)) * TICKS).round() as i64)
    }
}

#[derive(Default)]
pub(super) struct State {
    pub rev: u64,
    pub wake_hwnd: isize,
    source: String,
    sources: Vec<(String, String)>,
    title: String,
    artist: String,
    track: u64,
    timeline: Timeline,
    cover: Option<Arc<Cover>>,
    cover_size: u64,
}

impl State {
    pub fn playing(&self) -> bool {
        self.timeline.playing
    }
    fn bump(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        super::wake_ui(self.wake_hwnd);
    }
    pub fn fill(&self, out: &mut Snapshot, bar: bool) {
        out.has_session = !self.source.is_empty();
        out.title.clone_from(&self.title);
        out.track = self.track;
        out.playing = self.timeline.playing;
        out.cover = self.cover.clone();
        out.position = self.timeline.position();
        out.duration = self.timeline.duration;
        if bar {
            return;
        }
        out.source.clone_from(&self.source);
        out.sources.clone_from(&self.sources);
        out.artist.clone_from(&self.artist);
        out.seekable = self.timeline.seekable && self.track != 0;
    }
}

pub(super) fn source_title(id: &str) -> String {
    let stem = id
        .split('!')
        .next()
        .unwrap_or_default()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default();
    if stem.to_ascii_lowercase().ends_with(".exe") {
        stem[..stem.len() - 4].into()
    } else {
        stem.into()
    }
}

// 某些播放器在退出时会让异步请求一直悬挂。超时即取消，避免把退出和后续控制永远卡住。
macro_rules! wait {
    ($op:expr) => {{
        let operation = $op?;
        let (send, recv) = mpsc::channel();
        operation.when(move |result| {
            let _ = send.send(result);
        })?;
        match recv.recv_timeout(Duration::from_secs(3)) {
            Ok(v) => v,
            Err(_) => {
                let _ = operation.Cancel();
                Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_ABORT,
                ))
            }
        }
    }};
}

fn decode_cover(
    props: &Props,
    existing: Option<(u64, Arc<Cover>)>,
) -> Result<Option<(u64, Arc<Cover>)>> {
    let Ok(reference) = props.Thumbnail() else {
        return Ok(None);
    };
    // IRandomAccessStreamWithContentType 不能跨线程传送：通过 .when 零轮询等待完成信号，在本线程取结果。
    let opening = reference.OpenReadAsync()?;
    let (done_tx, done_rx) = mpsc::channel::<()>();
    opening.when(move |_| {
        let _ = done_tx.send(());
    })?;
    if done_rx.recv_timeout(Duration::from_secs(3)).is_err() {
        let _ = opening.Cancel();
        return Ok(None);
    }
    let stream = opening.GetResults()?;
    let result = (|| {
        let size = stream.Size()?;
        if !(1..=20_000_000).contains(&size) {
            return Ok(None);
        }
        // 同曲且封面流字节数未变：直接复用原 Arc<Cover>，跳过 WIC 解码并保持 Arc::ptr_eq 命中缩略图缓存。
        if let Some((prev_size, prev_cover)) = existing
            && prev_size == size
        {
            return Ok(Some((size, prev_cover)));
        }
        let decoder = wait!(BitmapDecoder::CreateAsync(&stream))?;
        let (w, h) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
        if w == 0 || h == 0 || w as u64 * h as u64 > 64_000_000 {
            return Ok(None);
        }
        let scale = (384. / w.max(h) as f64).min(1.);
        let width = ((w as f64 * scale).round() as u32).max(1);
        let height = ((h as f64 * scale).round() as u32).max(1);
        let transform = BitmapTransform::new()?;
        transform.SetScaledWidth(width)?;
        transform.SetScaledHeight(height)?;
        let data = wait!(decoder.GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage
        ))?;
        let pixels = data.DetachPixelData()?;
        if pixels.len() != width as usize * height as usize * 4 {
            return Ok(None);
        }
        Ok(Some((
            size,
            Arc::new(Cover::new(width, height, pixels.to_vec())),
        )))
    })();
    let _ = stream.Close();
    result
}

struct ManagerWatch {
    manager: Manager,
    current: i64,
    sessions: i64,
}

impl ManagerWatch {
    fn open(target: &Notify<Command>) -> Result<Self> {
        let manager = wait!(Manager::RequestAsync())?;
        let t = target.clone();
        let current = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            notify(&t, Command::Sessions);
            Ok(())
        }))?;
        let t = target.clone();
        let sessions = manager
            .SessionsChanged(&TypedEventHandler::new(move |_, _| {
                notify(&t, Command::Sessions);
                Ok(())
            }))
            .inspect_err(|_| {
                let _ = manager.RemoveCurrentSessionChanged(current);
            })?;
        Ok(Self {
            manager,
            current,
            sessions,
        })
    }

    fn select(&self, preferred: &str, state: &Shared<State>) -> Result<Option<Session>> {
        let mut sources = Vec::<(String, String)>::new();
        let current = self.manager.GetCurrentSession().ok();
        let mut selected: Option<(u8, Session)> = None;
        for s in self.manager.GetSessions()? {
            let Ok(id) = s.SourceAppUserModelId() else {
                continue;
            };
            let id = id.to_string();
            if id.is_empty() {
                continue;
            }
            if !sources.iter().any(|(key, _)| key.eq_ignore_ascii_case(&id)) {
                let title = source_title(&id);
                sources.push((id.clone(), title));
            }
            // 同应用多标签页（如 Chrome/Edge）按「正在播放 > 系统当前会话 > 其余」择优，绝不锁死首个已暂停标签页。
            if !preferred.is_empty() && preferred.eq_ignore_ascii_case(&id) {
                let is_playing = s
                    .GetPlaybackInfo()
                    .and_then(|p| p.PlaybackStatus())
                    .is_ok_and(|st| st == Playback::Playing);
                let is_current = current.as_ref().is_some_and(|c| c == &s);
                let rank = if is_playing && is_current {
                    3
                } else if is_playing {
                    2
                } else if is_current {
                    1
                } else {
                    0
                };
                if selected.as_ref().is_none_or(|(best, _)| rank > *best) {
                    selected = Some((rank, s));
                }
            }
        }
        {
            let mut data = state.lock().unwrap();
            if data.sources != sources {
                data.sources = sources;
                data.bump();
            }
        }
        // 固定了来源却未运行时，保持空闲，避免操控别的播放器。
        if preferred.is_empty() {
            Ok(current)
        } else {
            Ok(selected.map(|(_, s)| s))
        }
    }
}

impl Drop for ManagerWatch {
    fn drop(&mut self) {
        let _ = self.manager.RemoveCurrentSessionChanged(self.current);
        let _ = self.manager.RemoveSessionsChanged(self.sessions);
    }
}

struct SessionWatch {
    session: Session,
    metadata: Option<i64>,
    playback: Option<i64>,
    timeline: Option<i64>,
}

impl SessionWatch {
    fn new(session: Session, target: &Notify<Command>) -> Self {
        let t = target.clone();
        let metadata = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                notify(&t, Command::Metadata);
                Ok(())
            }))
            .ok();
        let t = target.clone();
        let playback = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                notify(&t, Command::Progress);
                Ok(())
            }))
            .ok();
        let t = target.clone();
        let timeline = session
            .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                notify(&t, Command::Progress);
                Ok(())
            }))
            .ok();
        Self {
            session,
            metadata,
            playback,
            timeline,
        }
    }

    fn read_meta(&self, state: &Shared<State>) -> Result<()> {
        let props = wait!(self.session.TryGetMediaPropertiesAsync())?;
        let title = props.Title().unwrap_or_default().to_string();
        let artist = props.Artist().unwrap_or_default().to_string();
        let mut hash = DefaultHasher::new();
        self.session
            .SourceAppUserModelId()?
            .to_string()
            .hash(&mut hash);
        title.hash(&mut hash);
        artist.hash(&mut hash);
        props
            .AlbumTitle()
            .unwrap_or_default()
            .to_string()
            .hash(&mut hash);
        props
            .AlbumArtist()
            .unwrap_or_default()
            .to_string()
            .hash(&mut hash);
        props
            .Subtitle()
            .unwrap_or_default()
            .to_string()
            .hash(&mut hash);
        props.TrackNumber().unwrap_or_default().hash(&mut hash);
        let track = hash.finish().max(1);
        let timeline = Timeline::read(&self.session).unwrap_or_default();
        let existing = {
            let mut data = state.lock().unwrap();
            let same = data.track == track;
            data.title = title;
            data.artist = artist;
            if !same {
                data.cover = None;
                data.cover_size = 0;
            }
            data.track = track;
            data.timeline = timeline;
            data.bump();
            if same {
                data.cover.as_ref().map(|c| (data.cover_size, c.clone()))
            } else {
                None
            }
        };
        if let Ok(decoded) = decode_cover(&props, existing) {
            let mut data = state.lock().unwrap();
            if data.track == track {
                match decoded {
                    Some((size, cover)) => {
                        let changed = data
                            .cover
                            .as_ref()
                            .is_none_or(|old| !Arc::ptr_eq(old, &cover));
                        data.cover = Some(cover);
                        data.cover_size = size;
                        if changed {
                            data.bump();
                        }
                    }
                    None => {
                        if data.cover.take().is_some() {
                            data.cover_size = 0;
                            data.bump();
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn control(&self, direction: i32) -> Result<bool> {
        match direction {
            -1 => wait!(self.session.TrySkipPreviousAsync()),
            1 => wait!(self.session.TrySkipNextAsync()),
            _ => wait!(self.session.TryTogglePlayPauseAsync()),
        }
    }

    fn seek(&self, state: &Shared<State>, track: u64, position: f64) -> Result<()> {
        let ticks = {
            let data = state.lock().unwrap();
            if track == 0 || data.track != track {
                return Ok(());
            }
            let Some(ticks) = data.timeline.target(position) else {
                return Ok(());
            };
            ticks
        };
        if wait!(self.session.TryChangePlaybackPositionAsync(ticks))? {
            let mut data = state.lock().unwrap();
            // 异步 seek 返回时若期间已切歌，绝不把旧曲进度覆写到新曲。
            if data.track == track {
                data.timeline.position =
                    (ticks as f64 / TICKS - data.timeline.start).clamp(0., data.timeline.duration);
                data.timeline.observed = Some(Instant::now());
                data.bump();
            }
        }
        Ok(())
    }
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        if let Some(k) = self.metadata {
            let _ = self.session.RemoveMediaPropertiesChanged(k);
        }
        if let Some(k) = self.playback {
            let _ = self.session.RemovePlaybackInfoChanged(k);
        }
        if let Some(k) = self.timeline {
            let _ = self.session.RemoveTimelinePropertiesChanged(k);
        }
    }
}

fn media_key(direction: i32) {
    let key = match direction {
        -1 => VK_MEDIA_PREV_TRACK,
        1 => VK_MEDIA_NEXT_TRACK,
        _ => VK_MEDIA_PLAY_PAUSE,
    };
    unsafe {
        keybd_event(key.0 as u8, 0, KEYEVENTF_EXTENDEDKEY, 0);
        keybd_event(key.0 as u8, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, 0);
    }
}

pub(super) fn run(
    rx: Receiver<Command>,
    target: Notify<Command>,
    state: Shared<State>,
    mut preferred: String,
) {
    let mut manager = None;
    let mut watch: Option<SessionWatch> = None;
    let mut metadata_pending = false;
    let mut probe = Instant::now();
    loop {
        let cmd = match rx.recv_timeout(probe.saturating_duration_since(Instant::now())) {
            Ok(c) => c,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => Command::Sessions,
        };
        match cmd {
            Command::Control(direction) => {
                let handled = watch
                    .as_ref()
                    .and_then(|w| w.control(direction).ok())
                    .unwrap_or(false);
                if !handled && preferred.is_empty() {
                    media_key(direction)
                }
                notify(&target, Command::Progress);
            }
            Command::Seek(track, pos) => {
                if let Some(w) = &watch {
                    let _ = w.seek(&state, track, pos);
                }
            }
            Command::Metadata => {
                metadata_pending = watch.as_ref().is_some_and(|w| w.read_meta(&state).is_err());
                if metadata_pending {
                    probe = Instant::now() + Duration::from_secs(4);
                }
            }
            Command::Progress => {
                if let Some(w) = &watch
                    && let Ok(t) = Timeline::read(&w.session)
                {
                    let mut s = state.lock().unwrap();
                    s.timeline = t;
                    s.bump();
                }
            }
            Command::Preferred(_) | Command::Sessions => {
                if let Command::Preferred(id) = cmd {
                    preferred = id
                }
                if manager.is_none() {
                    manager = ManagerWatch::open(&target).ok()
                }
                let selected = match manager.as_ref().map(|m| m.select(&preferred, &state)) {
                    Some(Ok(s)) => s,
                    _ => {
                        manager = None;
                        None
                    }
                };
                if watch.as_ref().map(|w| &w.session) != selected.as_ref() {
                    watch = selected.map(|s| SessionWatch::new(s, &target));
                    metadata_pending = watch.is_some();
                    let source = watch
                        .as_ref()
                        .and_then(|w| w.session.SourceAppUserModelId().ok())
                        .unwrap_or_default()
                        .to_string();
                    let mut s = state.lock().unwrap();
                    let wake_hwnd = s.wake_hwnd;
                    let rev = s.rev;
                    *s = State {
                        rev,
                        wake_hwnd,
                        source,
                        sources: std::mem::take(&mut s.sources),
                        ..Default::default()
                    };
                    s.bump();
                }
                let mut next = 30;
                if let Some(w) = &watch {
                    if metadata_pending || w.metadata.is_none() || state.lock().unwrap().track == 0
                    {
                        metadata_pending = w.read_meta(&state).is_err();
                        if metadata_pending {
                            next = 4;
                        }
                    }
                    if w.metadata.is_none() || w.playback.is_none() || w.timeline.is_none() {
                        next = 4
                    }
                    notify(&target, Command::Progress);
                }
                probe = Instant::now() + Duration::from_secs(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seek_clamps_to_relative_bounds_and_offsets_to_track_start() {
        let t = Timeline {
            start: 10.,
            duration: 240.,
            from: 2.,
            to: 239.,
            seekable: true,
            ..Default::default()
        };
        assert_eq!(t.target(-1.), Some(120_000_000));
        assert_eq!(t.target(500.), Some(2_490_000_000));
        assert_eq!(t.target(f64::NAN), None);
        assert_eq!(Timeline::default().target(1.), None);
    }

    #[test]
    fn source_names_strip_application_paths_and_suffixes() {
        assert_eq!(source_title(r"C:\Music\Player.EXE"), "Player");
        assert_eq!(source_title("Player.Name!App"), "Player.Name");
    }
}
