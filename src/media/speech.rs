//! Local Windows speech synthesis and independently controllable playback.
//! Synthesis is polled, not blocked on the UI thread. No audio is sent to a server.
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use windows::{
    core::{IInspectable, Interface, HSTRING},
    Foundation::{AsyncStatus, IAsyncOperation, TimeSpan, TypedEventHandler},
    Media::{
        Core::MediaSource,
        Playback::{
            MediaPlaybackState, MediaPlayer, MediaPlayerAudioCategory, MediaPlayerFailedEventArgs,
        },
        SpeechSynthesis::{SpeechSynthesisStream, SpeechSynthesizer},
    },
    Storage::Streams::{DataWriter, IRandomAccessStream, InMemoryRandomAccessStream},
};

use super::{bounded_position, validate_playback_rate};

#[derive(Clone, Copy, Debug)]
pub struct PlaybackSnapshot {
    pub loaded: bool,
    pub playing: bool,
    pub loading: bool,
    pub can_seek: bool,
    pub position_seconds: f64,
    pub duration_seconds: f64,
    pub rate: f64,
    pub volume: f64,
    pub repeat: bool,
}
impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            loaded: false,
            playing: false,
            loading: false,
            can_seek: false,
            position_seconds: 0.0,
            duration_seconds: 0.0,
            rate: 1.0,
            volume: 0.5,
            repeat: false,
        }
    }
}

fn native_error(error: windows::core::Error) -> String {
    // Native messages may contain OS/user data. Keep a diagnosable code only.
    format!(
        "Windows音声処理に失敗した (0x{:08X})。音声機能と出力デバイスを確認してください。",
        error.code().0 as u32
    )
}

fn validate_wav(wav: &[u8]) -> Result<(), String> {
    const INVALID: &str = "WAV音声データが不正です。";
    if wav.len() < 12
        || wav.len() > u32::MAX as usize
        || &wav[..4] != b"RIFF"
        || &wav[8..12] != b"WAVE"
    {
        return Err(INVALID.into());
    }
    let riff_size = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
    if riff_size.checked_add(8) != Some(wav.len()) {
        return Err(INVALID.into());
    }

    let mut offset = 12;
    let mut has_format = false;
    let mut has_audio = false;
    while offset < wav.len() {
        if wav.len() - offset < 8 {
            return Err(INVALID.into());
        }
        let chunk_size =
            u32::from_le_bytes(wav[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let next = offset
            .checked_add(8)
            .and_then(|start| start.checked_add(chunk_size))
            .and_then(|end| end.checked_add(chunk_size % 2))
            .ok_or(INVALID)?;
        if next > wav.len() {
            return Err(INVALID.into());
        }
        match &wav[offset..offset + 4] {
            b"fmt " => has_format = chunk_size >= 16,
            b"data" => has_audio = chunk_size > 0,
            _ => {}
        }
        offset = next;
    }
    if !has_format || !has_audio {
        return Err(INVALID.into());
    }
    Ok(())
}

fn wav_stream(wav: &[u8]) -> Result<IRandomAccessStream, String> {
    let stream = InMemoryRandomAccessStream::new().map_err(native_error)?;
    let writer = DataWriter::CreateDataWriter(&stream).map_err(native_error)?;
    writer.WriteBytes(wav).map_err(native_error)?;
    if writer
        .StoreAsync()
        .map_err(native_error)?
        .get()
        .map_err(native_error)? as usize
        != wav.len()
    {
        return Err("WAV音声データをメモリに読み込めませんでした。".into());
    }
    writer.DetachStream().map_err(native_error)?;
    stream.Seek(0).map_err(native_error)?;
    stream.cast().map_err(native_error)
}

trait SynthesisOperation {
    fn status(&self) -> Result<AsyncStatus, String>;
    fn cancel(&self) -> Result<(), String>;
    fn player(&self) -> Result<PlayerBackend, String>;
}

struct NativeSynthesis {
    _synthesizer: SpeechSynthesizer,
    operation: IAsyncOperation<SpeechSynthesisStream>,
}
impl SynthesisOperation for NativeSynthesis {
    fn status(&self) -> Result<AsyncStatus, String> {
        self.operation.Status().map_err(native_error)
    }
    fn cancel(&self) -> Result<(), String> {
        self.operation.Cancel().map_err(native_error)
    }
    fn player(&self) -> Result<PlayerBackend, String> {
        let stream = self.operation.GetResults().map_err(native_error)?;
        let content_type = stream.ContentType().map_err(native_error)?;
        PlayerBackend::native(stream.cast().map_err(native_error)?, content_type)
    }
}

struct PendingSpeech {
    operation: Box<dyn SynthesisOperation>,
    rate: f64,
    play_when_ready: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct SpeakerIdentity(Arc<()>);
impl PartialEq for SpeakerIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SpeakerIdentity {}
impl std::hash::Hash for SpeakerIdentity {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&Arc::as_ptr(&self.0), state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeakerStart {
    Pending,
    Failed,
    Started,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeakerStop {
    NotRequested,
    Succeeded,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeakerPlayer {
    Pending,
    NotCreated,
    Held,
    Closed,
    CloseFailed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeakerHandler {
    NotInstalled,
    Held,
    Released,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpeakerObservation {
    pub(crate) start: SpeakerStart,
    pub(crate) stop: SpeakerStop,
    pub(crate) player: SpeakerPlayer,
    pub(crate) handler: SpeakerHandler,
    pub(crate) refs_released: bool,
    pub(crate) lost: bool,
}
impl Default for SpeakerObservation {
    fn default() -> Self {
        Self {
            start: SpeakerStart::Pending,
            stop: SpeakerStop::NotRequested,
            player: SpeakerPlayer::Pending,
            handler: SpeakerHandler::NotInstalled,
            refs_released: false,
            lost: false,
        }
    }
}
#[derive(Clone)]
pub(crate) struct SpeakerWitness {
    identity: SpeakerIdentity,
    progress: Arc<Mutex<SpeakerObservation>>,
}
impl SpeakerWitness {
    pub(crate) fn identity(&self) -> SpeakerIdentity {
        self.identity.clone()
    }
    pub(crate) fn observation(&self) -> SpeakerObservation {
        match self.progress.lock() {
            Ok(progress) => *progress,
            Err(poisoned) => SpeakerObservation {
                lost: true,
                ..*poisoned.into_inner()
            },
        }
    }
    fn note(&self, update: impl FnOnce(&mut SpeakerObservation)) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.lost |= std::thread::panicking();
            update(&mut progress);
        }
    }
}
// Native calls must never hold the progress lock. If one unwinds, leave
// permanent evidence, including when dropping a partially built player.
struct SpeakerOperation(Option<SpeakerWitness>);
impl Drop for SpeakerOperation {
    fn drop(&mut self) {
        if std::thread::panicking() {
            if let Some(w) = &self.0 {
                w.note(|p| p.lost = true);
            }
        }
    }
}

pub(crate) struct SpeakerAttempt(SpeakerWitness);
impl SpeakerAttempt {
    pub(crate) fn new() -> Self {
        Self(SpeakerWitness {
            identity: SpeakerIdentity(Arc::new(())),
            progress: Arc::default(),
        })
    }
    pub(crate) fn identity(&self) -> SpeakerIdentity {
        self.0.identity()
    }
    pub(crate) fn witness(&self) -> SpeakerWitness {
        self.0.clone()
    }
    pub(crate) fn play_wav(self, wav: &[u8], rate: f64) -> Result<Speaker, String> {
        self.play_wav_with(wav, rate, || PlayerBackend::wav(wav))
    }
    fn play_wav_with(
        self,
        wav: &[u8],
        rate: f64,
        create: impl FnOnce() -> Result<PlayerBackend, String>,
    ) -> Result<Speaker, String> {
        let _operation = SpeakerOperation(Some(self.witness()));
        // Qwen only plays the original WAV. No voice enumeration is needed.
        let mut speaker = Speaker {
            shared: None,
            volume: 0.5,
            repeat: false,
            engine: None,
            pending: None,
            voices: Vec::new(),
        };
        let result = speaker.load_wav(wav, rate, create, Some(self.witness()));
        self.finish_start(result.is_ok());
        result.map(|()| speaker)
    }
    fn finish_start(&self, started: bool) {
        self.0.note(|p| {
            if p.player == SpeakerPlayer::Pending {
                p.player = SpeakerPlayer::NotCreated;
                p.refs_released = true;
            }
            p.start = if started {
                SpeakerStart::Started
            } else {
                SpeakerStart::Failed
            };
        });
    }

    pub(crate) fn abandon_untransferred(self) {
        self.finish_start(false);
    }

    #[cfg(all(not(test), not(feature = "early-trial")))]
    pub(crate) fn play_history_wav(
        self,
        wav: &[u8],
        events: Arc<HistoryMediaEvents>,
        before_play: impl FnOnce() -> Result<(), String>,
    ) -> Result<Speaker, String> {
        self.play_history_wav_with(wav, events, before_play, || PlayerBackend::wav(wav))
    }

    #[cfg(not(feature = "early-trial"))]
    fn play_history_wav_with(
        self,
        wav: &[u8],
        events: Arc<HistoryMediaEvents>,
        before_play: impl FnOnce() -> Result<(), String>,
        create: impl FnOnce() -> Result<PlayerBackend, String>,
    ) -> Result<Speaker, String> {
        let witness = self.witness();
        let _operation = SpeakerOperation(Some(witness.clone()));
        let result = (|| {
            validate_wav(wav)?;
            let mut playback = SpeechPlayback::new(
                create()?,
                1.0,
                0.5,
                false,
                Some(witness),
                Some(events.clone()),
            )?;
            before_play()?;
            events.arm_ended();
            if let Err(error) = playback.player().play() {
                let stopped = playback.stop();
                let closed = playback.release();
                stopped.and(closed)?;
                return Err(error);
            }
            Ok(Speaker {
                shared: None,
                volume: 0.5,
                repeat: false,
                engine: Some(playback),
                pending: None,
                voices: Vec::new(),
            })
        })();
        self.finish_start(result.is_ok());
        result
    }
}

#[derive(Default)]
pub(crate) struct HistoryMediaEvents {
    ended_armed: AtomicBool,
    ended: AtomicBool,
    failed: AtomicBool,
    unknown: AtomicBool,
}

impl HistoryMediaEvents {
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }
    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    pub(crate) fn unknown(&self) -> bool {
        self.unknown.load(Ordering::Acquire)
    }
    pub(crate) fn mark_unknown(&self) {
        self.unknown.store(true, Ordering::Release);
    }
    fn arm_ended(&self) {
        self.ended_armed.store(true, Ordering::Release);
    }
    fn record(&self, failed: bool) {
        if failed {
            self.failed.store(true, Ordering::Release);
        } else if self.ended_armed.load(Ordering::Acquire) {
            self.ended.store(true, Ordering::Release);
        }
    }
}

struct HandlerLifetime(Option<SpeakerWitness>);
impl Drop for HandlerLifetime {
    fn drop(&mut self) {
        if let Some(witness) = &self.0 {
            witness.note(|p| p.handler = SpeakerHandler::Released);
        }
    }
}

struct SpeakerEndedHandler {
    _lifetime: Arc<HandlerLifetime>,
    events: Arc<HistoryMediaEvents>,
}
impl SpeakerEndedHandler {
    fn report(&self) {
        self.events.record(false);
    }
}

struct SpeakerFailureHandler {
    failure: Arc<Mutex<Option<String>>>,
    _lifetime: Arc<HandlerLifetime>,
    events: Option<Arc<HistoryMediaEvents>>,
}
impl SpeakerFailureHandler {
    fn report(&self, message: String) {
        if let Some(events) = &self.events {
            events.record(true);
        }
        if let Ok(mut error) = self.failure.lock() {
            *error = Some(message);
        } else if let Some(events) = &self.events {
            events.mark_unknown();
        }
    }
}

trait PlayerControls {
    fn configure(&mut self, rate: f64, volume: f64, repeat: bool) -> Result<(), String>;
    fn install_handler(&mut self, handler: SpeakerFailureHandler) -> Result<(), String>;
    fn install_ended_handler(&mut self, handler: SpeakerEndedHandler) -> Result<(), String>;
    fn attach_source(&mut self) -> Result<(), String>;
    fn play(&mut self) -> Result<(), String>;
    fn resume(&mut self) -> Result<(), String> {
        self.play()
    }
    fn pause(&mut self) -> Result<(), String>;
    fn rewind(&mut self) -> Result<(), String>;
    fn close(&mut self) -> Result<(), String>;
    fn snapshot(&mut self) -> Result<PlaybackSnapshot, String>;
    fn set_rate(&mut self, rate: f64) -> Result<(), String>;
    fn set_volume(&mut self, volume: f64) -> Result<(), String>;
    fn set_repeat(&mut self, repeat: bool) -> Result<(), String>;
    fn seek(&mut self, seconds: f64) -> Result<(), String>;
}
#[cfg(test)]
use PlayerControls as TestPlayer;
enum PlayerBackend {
    Native(NativePlayer),
    #[cfg(test)]
    Fixture(Box<dyn TestPlayer>),
}
impl PlayerBackend {
    fn wav(wav: &[u8]) -> Result<Self, String> {
        Self::native(wav_stream(wav)?, HSTRING::from("audio/wav"))
    }
    fn native(stream: IRandomAccessStream, content_type: HSTRING) -> Result<Self, String> {
        Ok(Self::Native(NativePlayer {
            player: MediaPlayer::new().map_err(native_error)?,
            source: None,
            stream,
            content_type,
            rate: 1.0,
        }))
    }
    fn controls(&mut self) -> &mut dyn PlayerControls {
        match self {
            Self::Native(player) => player,
            #[cfg(test)]
            Self::Fixture(player) => player.as_mut(),
        }
    }
}

struct NativePlayer {
    player: MediaPlayer,
    source: Option<MediaSource>,
    stream: IRandomAccessStream,
    content_type: HSTRING,
    rate: f64,
}
impl PlayerControls for NativePlayer {
    fn configure(&mut self, rate: f64, volume: f64, repeat: bool) -> Result<(), String> {
        self.rate = rate;
        let player = &self.player;
        player.SetAutoPlay(false).map_err(native_error)?;
        player.SetVolume(volume).map_err(native_error)?;
        player.SetIsLoopingEnabled(repeat).map_err(native_error)?;
        player
            .SetAudioCategory(MediaPlayerAudioCategory::Speech)
            .map_err(native_error)?;
        // Do not intercept global media keys or displace another app's player.
        player
            .CommandManager()
            .map_err(native_error)?
            .SetIsEnabled(false)
            .map_err(native_error)?;
        Ok(())
    }
    fn install_handler(&mut self, handler: SpeakerFailureHandler) -> Result<(), String> {
        self.player
            .MediaFailed(&TypedEventHandler::new(
                move |_: &Option<MediaPlayer>, args: &Option<MediaPlayerFailedEventArgs>| {
                    let code = args.as_ref().and_then(|a| a.ExtendedErrorCode().ok());
                    handler.report(match code {
                        Some(code) => format!(
                            "音声の再生に失敗した (0x{:08X})。出力デバイスを確認してください。",
                            code.0 as u32
                        ),
                        None => "音声の再生に失敗した。出力デバイスを確認してください。".into(),
                    });
                    Ok(())
                },
            ))
            .map_err(native_error)?;
        Ok(())
    }
    fn install_ended_handler(&mut self, handler: SpeakerEndedHandler) -> Result<(), String> {
        self.player
            .MediaEnded(&TypedEventHandler::new(
                move |_: &Option<MediaPlayer>, _: &Option<IInspectable>| {
                    handler.report();
                    Ok(())
                },
            ))
            .map_err(native_error)?;
        Ok(())
    }
    fn attach_source(&mut self) -> Result<(), String> {
        let source = MediaSource::CreateFromStream(&self.stream, &self.content_type)
            .map_err(native_error)?;
        self.player.SetSource(&source).map_err(native_error)?;
        self.source = Some(source);
        self.set_rate(self.rate)
    }
    fn play(&mut self) -> Result<(), String> {
        self.player.Play().map_err(native_error)
    }
    fn resume(&mut self) -> Result<(), String> {
        let session = self.player.PlaybackSession().map_err(native_error)?;
        let duration = session.NaturalDuration().map_err(native_error)?.Duration;
        if duration > 0 && session.Position().map_err(native_error)?.Duration >= duration {
            session
                .SetPosition(TimeSpan { Duration: 0 })
                .map_err(native_error)?;
        }
        self.player.Play().map_err(native_error)
    }
    fn pause(&mut self) -> Result<(), String> {
        self.player.Pause().map_err(native_error)
    }
    fn rewind(&mut self) -> Result<(), String> {
        let session = self.player.PlaybackSession().map_err(native_error)?;
        if session.Position().map_err(native_error)?.Duration > 0 {
            session
                .SetPosition(TimeSpan { Duration: 0 })
                .map_err(native_error)?;
        }
        Ok(())
    }
    fn close(&mut self) -> Result<(), String> {
        self.player.Close().map_err(native_error)
    }
    fn snapshot(&mut self) -> Result<PlaybackSnapshot, String> {
        let session = self.player.PlaybackSession().map_err(native_error)?;
        let state = session.PlaybackState().map_err(native_error)?;
        Ok(PlaybackSnapshot {
            loaded: true,
            playing: state == MediaPlaybackState::Playing,
            loading: state == MediaPlaybackState::Opening || state == MediaPlaybackState::Buffering,
            can_seek: session.CanSeek().map_err(native_error)?,
            position_seconds: session.Position().map_err(native_error)?.Duration.max(0) as f64
                / 10_000_000.0,
            duration_seconds: session
                .NaturalDuration()
                .map_err(native_error)?
                .Duration
                .max(0) as f64
                / 10_000_000.0,
            rate: session.PlaybackRate().map_err(native_error)?,
            volume: self.player.Volume().map_err(native_error)?,
            repeat: self.player.IsLoopingEnabled().map_err(native_error)?,
        })
    }

    fn set_rate(&mut self, rate: f64) -> Result<(), String> {
        self.player
            .PlaybackSession()
            .map_err(native_error)?
            .SetPlaybackRate(rate)
            .map_err(native_error)
    }
    fn set_volume(&mut self, volume: f64) -> Result<(), String> {
        self.player.SetVolume(volume).map_err(native_error)
    }
    fn set_repeat(&mut self, repeat: bool) -> Result<(), String> {
        self.player
            .SetIsLoopingEnabled(repeat)
            .map_err(native_error)
    }
    fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let session = self.player.PlaybackSession().map_err(native_error)?;
        if !session.CanSeek().map_err(native_error)? {
            return Err("この音声の再生位置はまだ変更できません。".into());
        }
        let duration =
            session.NaturalDuration().map_err(native_error)?.Duration as f64 / 10_000_000.0;
        let position = bounded_position(seconds, duration)?;
        session
            .SetPosition(TimeSpan {
                Duration: (position * 10_000_000.0).round() as i64,
            })
            .map_err(native_error)
    }
}

struct SpeechPlayback {
    backend: Option<PlayerBackend>,
    failure: Arc<Mutex<Option<String>>>,
    witness: Option<SpeakerWitness>,
}
impl SpeechPlayback {
    fn new(
        backend: PlayerBackend,
        rate: f64,
        volume: f64,
        repeat: bool,
        witness: Option<SpeakerWitness>,
        history_events: Option<Arc<HistoryMediaEvents>>,
    ) -> Result<Self, String> {
        // From the first fallible setting on, every exit goes through release.
        let mut playback = Self {
            backend: Some(backend),
            failure: Arc::default(),
            witness,
        };
        if let Some(w) = &playback.witness {
            w.note(|p| p.player = SpeakerPlayer::Held);
        }
        playback.player().configure(rate, volume, repeat)?;
        let lifetime = Arc::new(HandlerLifetime(playback.witness.clone()));
        let handler = SpeakerFailureHandler {
            failure: playback.failure.clone(),
            _lifetime: lifetime.clone(),
            events: history_events.clone(),
        };
        if let Some(w) = &playback.witness {
            w.note(|p| p.handler = SpeakerHandler::Held);
        }
        playback.player().install_handler(handler)?;
        if let Some(events) = history_events {
            playback
                .player()
                .install_ended_handler(SpeakerEndedHandler {
                    _lifetime: lifetime,
                    events,
                })?;
        }
        playback.player().attach_source()?;
        Ok(playback)
    }

    fn player(&mut self) -> &mut dyn PlayerControls {
        self.backend.as_mut().expect("live playback").controls()
    }

    fn stop(&mut self) -> Result<(), String> {
        let _operation = SpeakerOperation(self.witness.clone());
        let result = self.player().pause().and_then(|()| self.player().rewind());
        if let Some(w) = &self.witness {
            w.note(|p| {
                if p.stop != SpeakerStop::Failed {
                    p.stop = if result.is_ok() {
                        SpeakerStop::Succeeded
                    } else {
                        SpeakerStop::Failed
                    };
                }
            });
        }
        result
    }

    fn release(&mut self) -> Result<(), String> {
        let Some(mut backend) = self.backend.take() else {
            return Ok(());
        };
        let _operation = SpeakerOperation(self.witness.clone());
        let result = backend.controls().close();
        if let Some(w) = &self.witness {
            w.note(|p| {
                p.player = if result.is_ok() {
                    SpeakerPlayer::Closed
                } else {
                    SpeakerPlayer::CloseFailed
                };
            });
        }
        drop(backend);
        if let Some(w) = &self.witness {
            w.note(|p| p.refs_released = true);
        }
        result
    }
    fn check_error(&self) -> Result<(), String> {
        if let Some(error) = self
            .failure
            .lock()
            .map_err(|_| "音声の再生状態を読み取れません。")?
            .as_ref()
        {
            return Err(error.clone());
        }
        Ok(())
    }
}
impl Drop for SpeechPlayback {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SharedSpeakerObservation {
    pub(crate) epoch: u64,
    pub(crate) active: bool,
    pub(crate) retiring: bool,
    pub(crate) lost: bool,
}
#[derive(Default)]
struct SharedSpeech {
    epoch: u64,
    lost: bool,
    history_output: Option<Rc<Cell<Option<u64>>>>,
    #[cfg(not(feature = "early-trial"))]
    last_attempt: Option<SpeakerWitness>,
    // A started player stays here from before configuration until Close,
    // release of all backend references and release of its own handler.
    players: Vec<SpeakerWitness>,
    retired: Vec<Box<dyn SynthesisOperation>>,
    #[cfg(test)]
    next_wav: Option<c0_speaker_tests::SharedWav>,
    #[cfg(test)]
    synthetic_wav_only: bool,
    #[cfg(test)]
    next_tts: Option<Arc<c0_speaker_tests::TtsProbe>>,
    #[cfg(test)]
    synthetic_tts_only: bool,
}
impl SharedSpeech {
    fn advance(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.lost |= self.epoch == u64::MAX;
    }
    fn retire(&mut self, operation: Box<dyn SynthesisOperation>) -> Result<(), String> {
        self.advance();
        self.retired.push(operation);
        // Keep custody even if Cancel fails or unwinds.
        let result = self.retired.last().unwrap().cancel();
        self.lost |= result.is_err();
        result
    }
}
fn synthesis_finished(operation: &dyn SynthesisOperation) -> Result<bool, String> {
    match operation.status()? {
        AsyncStatus::Started => Ok(false),
        AsyncStatus::Completed | AsyncStatus::Canceled | AsyncStatus::Error => Ok(true),
        _ => Err("音声合成の終了状態を確認できません。".into()),
    }
}

impl SpeakerObservation {
    pub(crate) fn failed(self) -> bool {
        self.lost || self.stop == SpeakerStop::Failed || self.player == SpeakerPlayer::CloseFailed
    }
    pub(crate) fn released(self) -> bool {
        self.refs_released
            && self.handler != SpeakerHandler::Held
            && match self.start {
                SpeakerStart::Failed => {
                    self.player == SpeakerPlayer::Closed
                        || (self.player == SpeakerPlayer::NotCreated
                            && self.handler == SpeakerHandler::NotInstalled)
                }
                SpeakerStart::Started => {
                    self.stop == SpeakerStop::Succeeded
                        && self.player == SpeakerPlayer::Closed
                        && self.handler == SpeakerHandler::Released
                }
                SpeakerStart::Pending => false,
            }
    }
}

pub struct Speaker {
    shared: Option<SharedSpeech>,
    volume: f64,
    repeat: bool,
    engine: Option<SpeechPlayback>,
    pending: Option<PendingSpeech>,
    pub voices: Vec<(String, String)>,
}
impl Speaker {
    pub(crate) fn bind_history_output(&mut self, scope: Rc<Cell<Option<u64>>>) {
        let shared = self.shared.as_mut().expect("shared app speaker");
        if shared.history_output.is_some() || shared.epoch != 0 {
            shared.lost = true;
            return;
        }
        shared.history_output = Some(scope);
    }

    pub(crate) fn history_output_matches(&self, expected: &Rc<Cell<Option<u64>>>) -> bool {
        self.shared
            .as_ref()
            .and_then(|shared| shared.history_output.as_ref())
            .is_some_and(|scope| Rc::ptr_eq(scope, expected))
    }

    fn history_output_reserved(&self) -> bool {
        self.shared
            .as_ref()
            .and_then(|shared| shared.history_output.as_ref())
            .is_some_and(|scope| scope.get().is_some())
    }

    fn check_output_start(&self) -> Result<(), String> {
        if self.history_output_reserved() {
            return Err("履歴の原音再生が終了してから操作してください。".into());
        }
        Ok(())
    }

    #[cfg(not(feature = "early-trial"))]
    pub(crate) fn shared_latest_witness(&self) -> Option<SpeakerWitness> {
        self.shared.as_ref()?.last_attempt.clone()
    }

    pub(crate) fn restore_observation(&self) -> SharedSpeakerObservation {
        let active = self.engine.is_some() || self.pending.is_some();
        let Some(shared) = self.shared.as_ref() else {
            return SharedSpeakerObservation {
                epoch: 0,
                active,
                retiring: false,
                lost: true,
            };
        };
        let current = self.engine.as_ref().and_then(|p| p.witness.as_ref());
        let mut found = false;
        let mut lost = shared.lost
            || shared.epoch == u64::MAX
            || (self.engine.is_some() && self.pending.is_some());
        let mut retiring = !shared.retired.is_empty();
        for witness in &shared.players {
            let o = witness.observation();
            lost |= o.failed();
            if current.is_some_and(|w| w.identity == witness.identity) {
                lost |= found
                    || o.start != SpeakerStart::Started
                    || o.player != SpeakerPlayer::Held
                    || o.refs_released;
                found = true;
            } else {
                retiring = true;
                lost |= o.start == SpeakerStart::Pending
                    || o.player == SpeakerPlayer::Held
                    || (o.start == SpeakerStart::Started && o.stop != SpeakerStop::Succeeded);
            }
        }
        lost |= found != self.engine.is_some();
        SharedSpeakerObservation {
            epoch: shared.epoch,
            active,
            retiring,
            lost,
        }
    }

    pub(crate) fn collect_retired(&mut self) {
        let Some(shared) = &mut self.shared else {
            return;
        };
        let mut i = 0;
        while i < shared.retired.len() {
            match synthesis_finished(&*shared.retired[i]) {
                Ok(true) => {
                    // Retired synthesis never supplies a player, even on Completed.
                    drop(shared.retired.swap_remove(i));
                    shared.advance();
                    continue;
                }
                Ok(false) => {}
                Err(_) => shared.lost = true,
            }
            i += 1;
        }
        let mut i = 0;
        while i < shared.players.len() {
            let o = shared.players[i].observation();
            shared.lost |= o.failed();
            if o.released() {
                shared.players.swap_remove(i);
                shared.advance();
            } else {
                i += 1;
            }
        }
    }

    pub(crate) fn release_current(&mut self) -> Result<(), String> {
        if let Some(mut engine) = self.engine.take() {
            if let Some(shared) = &mut self.shared {
                shared.advance();
                shared.lost |= engine.witness.as_ref().is_none_or(|w| {
                    !shared.players.iter().any(|p| p.identity == w.identity)
                        || w.observation().stop != SpeakerStop::Succeeded
                });
            }
            engine.release()?;
        }
        Ok(())
    }

    pub fn new() -> Self {
        let voices = SpeechSynthesizer::AllVoices()
            .map(|voices| {
                voices
                    .into_iter()
                    .filter_map(|v| {
                        Some((
                            v.Id().ok()?.to_string(),
                            format!("{} ({})", v.DisplayName().ok()?, v.Language().ok()?),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            volume: 0.5,
            repeat: false,
            engine: None,
            pending: None,
            shared: Some(SharedSpeech::default()),
            voices,
        }
    }

    /// Compatibility for older call sites; new controls use an explicit rate.
    pub fn say(&mut self, text: &str, voice_id: &str, slow: bool) -> Result<(), String> {
        self.say_at_rate(text, voice_id, if slow { 0.8 } else { 1.0 })
    }

    pub fn say_at_rate(&mut self, text: &str, voice_id: &str, rate: f64) -> Result<(), String> {
        self.check_output_start()?;
        self.ensure_reusable()?;
        let rate = validate_playback_rate(rate)?;
        if text.trim().is_empty() {
            return Err("読み上げる文章がありません。".into());
        }
        #[cfg(test)]
        if let Some(shared) = self.shared.as_mut() {
            if let Some(next) = shared.next_tts.take() {
                return self
                    .begin_synthesis(Box::new(c0_speaker_tests::SyntheticSynthesis(next)), rate);
            }
            assert!(
                !shared.synthetic_tts_only,
                "unexpected TTS synthesis without a fixture"
            );
        }
        let voices = SpeechSynthesizer::AllVoices().map_err(native_error)?;
        let voice = voices
            .into_iter()
            .find(|v| {
                if voice_id.is_empty() {
                    v.Language()
                        .map(|l| l.to_string().to_ascii_lowercase().starts_with("en"))
                        .unwrap_or(false)
                } else {
                    v.Id().map(|id| id.to_string() == voice_id).unwrap_or(false)
                }
            })
            .ok_or(
                "英語の音声が見つかりません。Windowsに英語の音声を追加し、設定を確認してください。",
            )?;
        let synthesizer = SpeechSynthesizer::new().map_err(native_error)?;
        synthesizer.SetVoice(&voice).map_err(native_error)?;
        // Synthesize at natural speed; the player owns all speed changes.
        synthesizer
            .Options()
            .map_err(native_error)?
            .SetSpeakingRate(1.0)
            .map_err(native_error)?;
        let operation = synthesizer
            .SynthesizeTextToStreamAsync(&HSTRING::from(text))
            .map_err(native_error)?;
        self.begin_synthesis(
            Box::new(NativeSynthesis {
                _synthesizer: synthesizer,
                operation,
            }),
            rate,
        )
    }

    fn begin_synthesis(
        &mut self,
        operation: Box<dyn SynthesisOperation>,
        rate: f64,
    ) -> Result<(), String> {
        // The new operation is already running when we try to stop the old one.
        let shared = self.shared.as_mut().expect("shared synthesis");
        shared.advance();
        shared.retired.push(operation);
        let index = shared.retired.len() - 1;
        let stopped = self.stop().and_then(|()| self.release_current());
        let shared = self.shared.as_mut().unwrap();
        let operation = shared.retired.swap_remove(index);
        if let Err(error) = stopped {
            let _ = shared.retire(operation);
            return Err(error);
        }
        self.pending = Some(PendingSpeech {
            operation,
            rate,
            play_when_ready: true,
        });
        Ok(())
    }

    pub(crate) fn tracked_identity(&self) -> Option<SpeakerIdentity> {
        if self.shared.is_some() {
            return None;
        }
        self.engine
            .as_ref()?
            .witness
            .as_ref()
            .map(SpeakerWitness::identity)
    }
    fn ensure_reusable(&self) -> Result<(), String> {
        if self.tracked_identity().is_some() {
            return Err("この再生中に別の音声は開始できません。".into());
        }
        Ok(())
    }
    pub(crate) fn stop_and_release(mut self) -> Result<(), String> {
        // Detach before Pause so Speaker::drop never retries a failed or
        // unwinding request. The local engine still owns Close on all exits.
        let Some(mut engine) = self.engine.take() else {
            return self.stop();
        };
        let stopped = engine.stop();
        let released = engine.release();
        stopped.and(released)
    }
    /// Play a saved WAV through the same controllable player used for speech synthesis.
    pub fn play_wav(&mut self, wav: &[u8], rate: f64) -> Result<(), String> {
        #[cfg(test)]
        {
            let synthetic_only = self
                .shared
                .as_ref()
                .is_some_and(|shared| shared.synthetic_wav_only);
            let mut fixture = self
                .shared
                .as_mut()
                .and_then(|shared| shared.next_wav.take());
            let played = self.play_wav_with(wav, rate, || match fixture.take() {
                Some(fixture) => fixture.make(wav, rate),
                None => {
                    assert!(
                        !synthetic_only,
                        "unexpected WAV backend creation without a fixture"
                    );
                    PlayerBackend::wav(wav)
                }
            });
            if let Some(shared) = &mut self.shared {
                shared.next_wav = fixture;
            }
            played
        }
        #[cfg(not(test))]
        self.play_wav_with(wav, rate, || PlayerBackend::wav(wav))
    }
    fn play_wav_with(
        &mut self,
        wav: &[u8],
        rate: f64,
        create: impl FnOnce() -> Result<PlayerBackend, String>,
    ) -> Result<(), String> {
        self.load_wav(wav, rate, create, None)
    }
    fn load_wav(
        &mut self,
        wav: &[u8],
        rate: f64,
        create: impl FnOnce() -> Result<PlayerBackend, String>,
        witness: Option<SpeakerWitness>,
    ) -> Result<(), String> {
        self.check_output_start()?;
        self.ensure_reusable()?;
        let rate = validate_playback_rate(rate)?;
        validate_wav(wav)?;
        self.install_playback(rate, true, create, witness)
    }

    fn install_playback(
        &mut self,
        rate: f64,
        play: bool,
        create: impl FnOnce() -> Result<PlayerBackend, String>,
        witness: Option<SpeakerWitness>,
    ) -> Result<(), String> {
        self.check_output_start()?;
        let attempt = self.shared.as_mut().map(|shared| {
            let attempt = SpeakerAttempt::new();
            shared.advance();
            let witness = attempt.witness();
            #[cfg(not(feature = "early-trial"))]
            {
                shared.last_attempt = Some(witness.clone());
            }
            shared.players.push(witness);
            attempt
        });
        let witness = attempt.as_ref().map(SpeakerAttempt::witness).or(witness);
        let _operation = SpeakerOperation(witness.clone());
        let result = (|| {
            let mut playback =
                SpeechPlayback::new(create()?, rate, self.volume, self.repeat, witness, None)?;
            self.stop()?;
            self.release_current()?;
            // On Play failure only this local player is released by Drop.
            if play {
                playback.player().play()?;
            }
            self.engine = Some(playback);
            Ok(())
        })();
        if let Some(attempt) = attempt {
            attempt.finish_start(result.is_ok());
            if result.is_err() {
                self.shared.as_mut().unwrap().advance();
            }
        }
        result
    }

    fn poll(&mut self) -> Result<(), String> {
        if self.history_output_reserved() {
            if let Some(pending) = self.pending.take() {
                self.shared
                    .as_mut()
                    .expect("shared pending synthesis")
                    .retire(pending.operation)?;
            }
            return Ok(());
        }
        let Some(pending) = self.pending.as_ref() else {
            return Ok(());
        };
        match synthesis_finished(&*pending.operation) {
            Ok(false) => return Ok(()),
            Err(error) => {
                let shared = self.shared.as_mut().unwrap();
                shared.lost = true;
                let _ = shared.retire(self.pending.take().unwrap().operation);
                return Err(error);
            }
            Ok(true) => {}
        }
        let pending = self.pending.take().unwrap();
        self.shared.as_mut().unwrap().advance();
        self.install_playback(
            pending.rate,
            pending.play_when_ready,
            || pending.operation.player(),
            None,
        )
    }

    /// Poll globally, including while the chat tab is hidden.
    pub fn snapshot(&mut self) -> Result<PlaybackSnapshot, String> {
        self.poll()?;
        if let Some(pending) = &self.pending {
            return Ok(PlaybackSnapshot {
                loaded: true,
                loading: true,
                rate: pending.rate,
                volume: self.volume,
                repeat: self.repeat,
                ..Default::default()
            });
        }
        let Some(engine) = &mut self.engine else {
            return Ok(PlaybackSnapshot {
                volume: self.volume,
                repeat: self.repeat,
                ..Default::default()
            });
        };
        engine.check_error()?;
        engine.player().snapshot()
    }

    pub fn pause(&mut self) -> Result<(), String> {
        if let Some(pending) = &mut self.pending {
            pending.play_when_ready = false;
            return Ok(());
        }
        let engine = self.engine.as_mut().ok_or("再生する音声がありません。")?;
        engine.player().pause()
    }
    pub fn resume(&mut self) -> Result<(), String> {
        self.check_output_start()?;
        if let Some(pending) = &mut self.pending {
            pending.play_when_ready = true;
            return Ok(());
        }
        let engine = self.engine.as_mut().ok_or("再生する音声がありません。")?;
        engine.check_error()?;
        engine.player().resume()
    }
    pub fn stop(&mut self) -> Result<(), String> {
        if let Some(pending) = self.pending.take() {
            self.shared.as_mut().unwrap().retire(pending.operation)?;
        }
        if let Some(engine) = &mut self.engine {
            engine.stop()?;
        }
        Ok(())
    }
    pub fn set_rate(&mut self, rate: f64) -> Result<(), String> {
        let rate = validate_playback_rate(rate)?;
        if let Some(pending) = &mut self.pending {
            pending.rate = rate;
            return Ok(());
        }
        if let Some(engine) = &mut self.engine {
            engine.check_error()?;
            engine.player().set_rate(rate)?;
        }
        Ok(())
    }
    pub fn set_volume(&mut self, volume: f64) -> Result<(), String> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err("音量は0〜100%で指定してください。".into());
        }
        if let Some(engine) = &mut self.engine {
            engine.player().set_volume(volume)?;
        }
        self.volume = volume;
        Ok(())
    }

    pub fn set_repeat(&mut self, repeat: bool) -> Result<(), String> {
        if let Some(engine) = &mut self.engine {
            engine.player().set_repeat(repeat)?;
        }
        self.repeat = repeat;
        Ok(())
    }
    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("音声を準備中のため、再生位置はまだ変更できません。".into());
        }
        let engine = self.engine.as_mut().ok_or("再生する音声がありません。")?;
        engine.check_error()?;
        engine.player().seek(seconds)
    }
    pub fn seek_relative(&mut self, seconds: f64) -> Result<(), String> {
        let snapshot = self.snapshot()?;
        self.seek(snapshot.position_seconds + seconds)
    }
}
impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // One mono 16-bit PCM sample at 8 kHz; no Windows audio device is needed to parse it.
    const PCM_WAV: &[u8] = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";

    #[test]
    fn wav_validation_checks_signature_declared_length_and_chunks() {
        validate_wav(PCM_WAV).unwrap();
        let mut bad_signature = PCM_WAV.to_vec();
        bad_signature[..4].copy_from_slice(b"RIFX");
        let mut bad_type = PCM_WAV.to_vec();
        bad_type[8..12].copy_from_slice(b"AVI ");
        let mut bad_chunk_length = PCM_WAV.to_vec();
        bad_chunk_length[40..44].copy_from_slice(&100u32.to_le_bytes());
        for invalid in [
            &b""[..],
            &b"RIFF\x04\0\0\0WAVE"[..],
            &PCM_WAV[..PCM_WAV.len() - 1],
            bad_signature.as_slice(),
            bad_type.as_slice(),
            bad_chunk_length.as_slice(),
        ] {
            assert!(validate_wav(invalid).is_err());
        }
    }

    #[test]
    fn invalid_wav_does_not_change_unloaded_player_state() {
        let mut speaker = Speaker {
            shared: Some(SharedSpeech::default()),
            volume: 0.5,
            repeat: false,
            engine: None,
            pending: None,
            voices: vec![],
        };
        speaker.set_volume(0.7).unwrap();
        speaker.set_repeat(true).unwrap();
        assert!(speaker.play_wav(b"invalid", 1.0).is_err());
        assert!(speaker.play_wav(PCM_WAV, f64::NAN).is_err());
        let state = speaker.snapshot().unwrap();
        assert!(!state.loaded);
        assert!(!state.loading);
        assert_eq!(state.volume, 0.7);
        assert!(state.repeat);
    }

    #[test]
    fn unloaded_player_is_safe_without_a_voice_or_audio_device() {
        let mut speaker = Speaker {
            shared: Some(SharedSpeech::default()),
            volume: 0.5,
            repeat: false,
            engine: None,
            pending: None,
            voices: vec![],
        };
        assert!(!speaker.snapshot().unwrap().loaded);
        for invalid in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            assert!(speaker.set_volume(invalid).is_err());
        }
        speaker.set_volume(0.7).unwrap();
        speaker.set_repeat(true).unwrap();
        assert!(speaker.snapshot().unwrap().repeat);
        speaker.stop().unwrap();
        let stopped = speaker.snapshot().unwrap();
        assert!(stopped.repeat);
        assert_eq!(stopped.volume, 0.7);
        assert!(speaker.pause().is_err());
        assert!(speaker.resume().is_err());
        assert!(speaker.seek(0.0).is_err());
        assert!(speaker.say(" ", "", false).is_err());
        assert!(speaker.say_at_rate("test", "", f64::NAN).is_err());
    }

    #[test]
    fn windows_playback_controls_initialize_without_playing_audio() {
        let player = MediaPlayer::new().expect("Windows MediaPlayer activation");
        player.SetAutoPlay(false).unwrap();
        player
            .CommandManager()
            .unwrap()
            .SetIsEnabled(false)
            .unwrap();
        let session = player.PlaybackSession().unwrap();
        for volume in [0.0, 0.7, 1.0] {
            player.SetVolume(volume).unwrap();
            assert!((player.Volume().unwrap() - volume).abs() < 0.0001);
        }
        for repeat in [true, false] {
            player.SetIsLoopingEnabled(repeat).unwrap();
            assert_eq!(player.IsLoopingEnabled().unwrap(), repeat);
            player.Pause().unwrap();
            assert_ne!(
                session.PlaybackState().unwrap(),
                MediaPlaybackState::Playing
            );
        }
        for rate in [0.5, 1.0, 4.0] {
            session.SetPlaybackRate(rate).unwrap();
            assert!((session.PlaybackRate().unwrap() - rate).abs() < 0.0001);
        }
        assert_ne!(
            session.PlaybackState().unwrap(),
            MediaPlaybackState::Playing
        );
        player.Close().unwrap();
    }
}

#[cfg(test)]
pub(crate) mod c0_speaker_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    pub(crate) const WAV:&[u8]=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Fault {
        None,
        Create,
        Configure,
        Install,
        InstallEnded,
        Play,
        Pause,
        Rewind,
        Close,
        Snapshot,
    }
    pub(crate) struct Probe {
        pub(crate) creates: AtomicUsize,
        calls: Mutex<Vec<&'static str>>,
        pub(crate) fault: Mutex<Fault>,
        retained: Mutex<Option<Arc<SpeakerFailureHandler>>>,
        retained_ended: Mutex<Option<Arc<SpeakerEndedHandler>>>,
        failed: Mutex<std::sync::Weak<SpeakerFailureHandler>>,
        ended: Mutex<std::sync::Weak<SpeakerEndedHandler>>,
        snapshot_position: Mutex<Option<f64>>,
    }
    impl Default for Probe {
        fn default() -> Self {
            Self {
                creates: AtomicUsize::new(0),
                calls: Mutex::new(vec![]),
                fault: Mutex::new(Fault::None),
                retained: Mutex::new(None),
                retained_ended: Mutex::new(None),
                failed: Mutex::default(),
                ended: Mutex::default(),
                snapshot_position: Mutex::default(),
            }
        }
    }
    impl Probe {
        pub(crate) fn failed_handler_retained(&self) -> bool {
            self.retained.lock().unwrap().is_some()
        }
        pub(crate) fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().clone()
        }
        pub(crate) fn release(&self) {
            self.retained.lock().unwrap().take();
        }
        pub(crate) fn late_failure(&self) {
            self.retained
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .report("synthetic delayed failure".into());
        }
        pub(crate) fn emit_failed(&self) -> bool {
            let Some(handler) = self.failed.lock().unwrap().upgrade() else {
                return false;
            };
            handler.report("synthetic delayed failure".into());
            true
        }
        pub(crate) fn emit_ended(&self) -> bool {
            let Some(handler) = self.ended.lock().unwrap().upgrade() else {
                return false;
            };
            handler.report();
            true
        }
        pub(crate) fn release_failed(&self) {
            self.release();
        }
        pub(crate) fn release_ended(&self) {
            self.retained_ended.lock().unwrap().take();
        }
        pub(crate) fn set_snapshot_position(&self, seconds: f64) {
            *self.snapshot_position.lock().unwrap() = Some(seconds);
        }
        pub(crate) fn detached_history_notification(
            &self,
        ) -> Option<impl Fn(bool) + Send + 'static> {
            let events = self.ended.lock().unwrap().upgrade()?.events.clone();
            Some(move |failed| events.record(failed))
        }
        fn call(&self, name: &'static str, fault: Fault) -> Result<(), String> {
            self.calls.lock().unwrap().push(name);
            if fault != Fault::None && *self.fault.lock().unwrap() == fault {
                Err(format!("synthetic {name} failure"))
            } else {
                Ok(())
            }
        }
    }
    pub(crate) struct Case {
        pub(crate) probe: Arc<Probe>,
        pub(crate) retain: bool,
    }
    impl Default for Case {
        fn default() -> Self {
            Self {
                probe: Arc::new(Probe::default()),
                retain: false,
            }
        }
    }
    struct Player {
        case: Case,
        handler: Option<Arc<SpeakerFailureHandler>>,
        ended: Option<Arc<SpeakerEndedHandler>>,
        state: PlaybackSnapshot,
    }
    impl TestPlayer for Player {
        fn configure(&mut self, rate: f64, volume: f64, repeat: bool) -> Result<(), String> {
            self.case.probe.call("configure", Fault::Configure)?;
            self.state.rate = rate;
            self.state.volume = volume;
            self.state.repeat = repeat;
            Ok(())
        }
        fn install_handler(&mut self, h: SpeakerFailureHandler) -> Result<(), String> {
            self.case.probe.call("install", Fault::Install)?;
            let h = Arc::new(h);
            *self.case.probe.failed.lock().unwrap() = Arc::downgrade(&h);
            self.handler = Some(h);
            Ok(())
        }
        fn install_ended_handler(&mut self, handler: SpeakerEndedHandler) -> Result<(), String> {
            self.case.probe.call("install-ended", Fault::InstallEnded)?;
            let handler = Arc::new(handler);
            *self.case.probe.ended.lock().unwrap() = Arc::downgrade(&handler);
            self.ended = Some(handler);
            Ok(())
        }
        fn attach_source(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn play(&mut self) -> Result<(), String> {
            self.case.probe.call("play", Fault::Play)?;
            self.state.playing = true;
            Ok(())
        }
        fn pause(&mut self) -> Result<(), String> {
            self.case.probe.call("pause", Fault::Pause)?;
            self.state.playing = false;
            Ok(())
        }
        fn rewind(&mut self) -> Result<(), String> {
            self.case.probe.call("rewind", Fault::Rewind)?;
            self.state.position_seconds = 0.;
            Ok(())
        }
        fn close(&mut self) -> Result<(), String> {
            self.case.probe.call("close", Fault::Close)
        }
        fn snapshot(&mut self) -> Result<PlaybackSnapshot, String> {
            self.case.probe.call("snapshot", Fault::Snapshot)?;
            let mut state = self.state;
            if let Some(position) = *self.case.probe.snapshot_position.lock().unwrap() {
                state.position_seconds = position;
            }
            Ok(state)
        }
        fn set_rate(&mut self, v: f64) -> Result<(), String> {
            self.case.probe.call("rate", Fault::None)?;
            self.state.rate = v;
            Ok(())
        }
        fn set_volume(&mut self, v: f64) -> Result<(), String> {
            self.case.probe.call("volume", Fault::None)?;
            self.state.volume = v;
            Ok(())
        }
        fn set_repeat(&mut self, v: bool) -> Result<(), String> {
            self.case.probe.call("repeat", Fault::None)?;
            self.state.repeat = v;
            Ok(())
        }
        fn seek(&mut self, v: f64) -> Result<(), String> {
            self.case.probe.call("seek", Fault::None)?;
            self.state.position_seconds = v;
            Ok(())
        }
    }
    impl Drop for Player {
        fn drop(&mut self) {
            let failed = self.handler.take();
            let ended = self.ended.take();
            if self.case.retain {
                *self.case.probe.retained.lock().unwrap() = failed;
                *self.case.probe.retained_ended.lock().unwrap() = ended;
            } else {
                drop(failed);
                drop(ended);
            }
            // Waiting tests can release either retained handler after this marker.
            self.case.probe.calls.lock().unwrap().push("drop");
        }
    }
    pub(super) struct SharedWav {
        case: Case,
        inspect: Box<dyn FnOnce(&[u8], f64)>,
    }

    impl SharedWav {
        pub(super) fn make(self, wav: &[u8], rate: f64) -> Result<PlayerBackend, String> {
            (self.inspect)(wav, rate);
            backend(self.case)
        }
    }

    pub(crate) fn observe_next_shared_wav(
        speaker: &mut Speaker,
        case: Case,
        inspect: impl FnOnce(&[u8], f64) + 'static,
    ) {
        let shared = speaker.shared.as_mut().expect("shared app speaker");
        assert!(shared.next_wav.is_none());
        shared.synthetic_wav_only = true;
        shared.next_wav = Some(SharedWav {
            case,
            inspect: Box::new(inspect),
        });
    }

    fn backend(case: Case) -> Result<PlayerBackend, String> {
        case.probe.creates.fetch_add(1, Ordering::SeqCst);
        case.probe.call("create", Fault::Create)?;
        Ok(PlayerBackend::Fixture(Box::new(Player {
            case,
            handler: None,
            ended: None,
            state: PlaybackSnapshot {
                loaded: true,
                can_seek: true,
                position_seconds: 0.5,
                duration_seconds: 1.,
                ..Default::default()
            },
        })))
    }
    pub(crate) fn synthetic(
        a: SpeakerAttempt,
        wav: &[u8],
        rate: f64,
        case: Case,
    ) -> Result<Speaker, String> {
        a.play_wav_with(wav, rate, move || backend(case))
    }
    #[cfg(not(feature = "early-trial"))]
    pub(crate) fn synthetic_history_wav(
        attempt: SpeakerAttempt,
        wav: &[u8],
        case: Case,
        inspect: impl FnOnce(&[u8], f64),
        events: Arc<HistoryMediaEvents>,
        before_play: impl FnOnce() -> Result<(), String>,
    ) -> Result<Speaker, String> {
        attempt.play_history_wav_with(wav, events, before_play, || {
            inspect(wav, 1.0);
            backend(case)
        })
    }
    #[test]
    fn s01_invalid_input_and_create_failure_never_create_live_player() {
        for (wav, rate) in [
            (b"invalid".as_slice(), 1.),
            (WAV, f64::NAN),
            (WAV, 0.49),
            (WAV, 4.01),
        ] {
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let case = Case::default();
            let p = case.probe.clone();
            assert!(synthetic(a, wav, rate, case).is_err());
            assert_eq!(p.creates.load(Ordering::SeqCst), 0);
            let s = w.observation();
            assert_eq!(s.start, SpeakerStart::Failed);
            assert_eq!(s.player, SpeakerPlayer::NotCreated);
            assert!(s.refs_released);
        }
        let a = SpeakerAttempt::new();
        let w = a.witness();
        let case = Case::default();
        let p = case.probe.clone();
        *p.fault.lock().unwrap() = Fault::Create;
        assert!(synthetic(a, WAV, 1., case).is_err());
        assert_eq!(p.calls(), vec!["create"]);
        assert_eq!(w.observation().player, SpeakerPlayer::NotCreated);
    }
    #[test]
    fn s01_configure_handler_play_failures_close_once() {
        for f in [Fault::Configure, Fault::Install, Fault::Play] {
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let c = Case::default();
            let p = c.probe.clone();
            *p.fault.lock().unwrap() = f;
            assert!(synthetic(a, WAV, 1., c).is_err());
            assert_eq!(p.calls().iter().filter(|&&x| x == "close").count(), 1);
            assert_eq!(p.calls().iter().filter(|&&x| x == "drop").count(), 1);
            let o = w.observation();
            assert_eq!(o.start, SpeakerStart::Failed);
            assert_eq!(o.player, SpeakerPlayer::Closed);
            assert!(o.refs_released);
            assert!(!o.lost);
        }
    }
    #[test]
    fn s01_release_keeps_retained_handler_pending_and_observation_passive() {
        let a = SpeakerAttempt::new();
        let w = a.witness();
        let c = Case {
            retain: true,
            ..Case::default()
        };
        let p = c.probe.clone();
        synthetic(a, WAV, 1., c)
            .unwrap()
            .stop_and_release()
            .unwrap();
        let o = w.observation();
        assert_eq!(o.stop, SpeakerStop::Succeeded);
        assert_eq!(o.player, SpeakerPlayer::Closed);
        assert!(o.refs_released);
        assert_eq!(o.handler, SpeakerHandler::Held);
        let calls = p.calls();
        for _ in 0..4 {
            w.observation();
        }
        assert_eq!(p.calls(), calls);
        p.release();
        assert_eq!(w.observation().handler, SpeakerHandler::Released);
    }
    #[test]
    fn s01_stop_close_failures_stay_distinct_and_do_not_repeat_on_drop() {
        for f in [Fault::Pause, Fault::Rewind, Fault::Close] {
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let c = Case::default();
            let p = c.probe.clone();
            let s = synthetic(a, WAV, 1., c).unwrap();
            *p.fault.lock().unwrap() = f;
            assert!(s.stop_and_release().is_err());
            assert_eq!(p.calls().iter().filter(|&&x| x == "close").count(), 1);
            let o = w.observation();
            assert!(o.refs_released);
            if f == Fault::Close {
                assert_eq!(o.player, SpeakerPlayer::CloseFailed);
            } else {
                assert_eq!(o.stop, SpeakerStop::Failed);
                assert_eq!(o.player, SpeakerPlayer::Closed);
            }
        }
    }
    #[test]
    fn s01_shared_stop_resume_preserves_volume_repeat_and_engine() {
        let mut s = Speaker {
            shared: Some(SharedSpeech::default()),
            volume: 0.5,
            repeat: false,
            engine: None,
            pending: None,
            voices: vec![],
        };
        s.set_volume(0.7).unwrap();
        s.set_repeat(true).unwrap();
        let c = Case::default();
        let p = c.probe.clone();
        s.play_wav_with(WAV, 1., move || backend(c)).unwrap();
        s.stop().unwrap();
        assert!(!p.calls().contains(&"close"));
        let paused = s.snapshot().unwrap();
        assert!(paused.loaded);
        assert!(!paused.playing);
        assert_eq!(paused.volume, 0.7);
        assert!(paused.repeat);
        s.resume().unwrap();
        assert!(s.snapshot().unwrap().playing);
        drop(s);
        assert_eq!(p.calls().iter().filter(|&&x| x == "close").count(), 1);
    }

    #[test]
    fn s01_tracked_restart_rejected_before_second_create() {
        let a = SpeakerAttempt::new();
        let id = a.identity();
        let mut s = synthetic(a, WAV, 1., Case::default()).unwrap();
        let c = Case::default();
        let p = c.probe.clone();
        assert!(s.play_wav_with(WAV, 1., move || backend(c)).is_err());
        assert_eq!(p.creates.load(Ordering::SeqCst), 0);
        assert!(s.tracked_identity().as_ref() == Some(&id));
        s.stop_and_release().unwrap();
    }
    #[test]
    fn s01_drop_and_unwind_do_not_invent_release_success() {
        for unwind in [false, true] {
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let c = Case::default();
            let p = c.probe.clone();
            let s = synthetic(a, WAV, 1., c).unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _speaker = s;
                if unwind {
                    panic!("synthetic owner unwind");
                }
            }));
            assert_eq!(result.is_err(), unwind);
            assert_eq!(p.calls().iter().filter(|&&x| x == "close").count(), 1);
            let o = w.observation();
            if unwind {
                assert!(o.lost || !o.refs_released);
            } else {
                assert!(o.refs_released);
                assert_eq!(o.player, SpeakerPlayer::Closed);
            }
        }
    }
    // Use the real shared load/play path with the synthetic native backend.
    pub(crate) fn play_shared(
        speaker: &mut Speaker,
        wav: &[u8],
        rate: f64,
        case: Case,
    ) -> Result<(), String> {
        speaker.play_wav_with(wav, rate, move || backend(case))
    }

    #[test]
    fn h_s_shared_two_starts_and_stop_resume_keep_settings() {
        let mut speaker = Speaker::new();
        speaker.set_volume(0.37).unwrap();
        speaker.set_repeat(true).unwrap();
        let first = Case {
            retain: true,
            ..Case::default()
        };
        let old = first.probe.clone();
        play_shared(&mut speaker, WAV, 1., first).unwrap();
        let before = speaker.restore_observation();
        speaker.stop().unwrap();
        assert!(
            speaker.restore_observation().active,
            "panel stop preserves resume target"
        );
        speaker.resume().unwrap();
        let second = Case::default();
        let next = second.probe.clone();
        play_shared(&mut speaker, WAV, 1., second).unwrap();
        let changed = speaker.restore_observation();
        assert!(
            changed.epoch > before.epoch && changed.active && changed.retiring && !changed.lost
        );
        old.late_failure();
        speaker.stop().unwrap();
        speaker.release_current().unwrap();
        old.release();
        speaker.collect_retired();
        let ended = speaker.restore_observation();
        assert!(!ended.active && !ended.retiring && !ended.lost);
        assert_eq!(old.calls().iter().filter(|v| **v == "close").count(), 1);
        assert_eq!(next.calls().iter().filter(|v| **v == "close").count(), 1);
        let value = speaker.snapshot().unwrap();
        assert_eq!(value.volume, 0.37);
        assert!(value.repeat);
    }

    #[test]
    fn h_s_shared_play_failure_releases_only_new_player_and_waits_for_handler() {
        let mut speaker = Speaker::new();
        let case = Case {
            retain: true,
            ..Case::default()
        };
        let probe = case.probe.clone();
        *probe.fault.lock().unwrap() = Fault::Play;
        assert!(play_shared(&mut speaker, WAV, 1., case).is_err());
        let observed = speaker.restore_observation();
        assert!(!observed.active && observed.retiring && !observed.lost);
        let calls = probe.calls();
        assert_eq!(calls.iter().filter(|v| **v == "close").count(), 1);
        for _ in 0..3 {
            let _ = speaker.restore_observation();
        }
        assert_eq!(probe.calls(), calls, "observation never polls or plays");
        speaker.collect_retired();
        assert!(speaker.restore_observation().retiring);
        probe.release();
        speaker.collect_retired();
        let ended = speaker.restore_observation();
        assert!(!ended.active && !ended.retiring && !ended.lost);
    }

    #[test]
    fn h_s_shared_close_failure_is_not_erased_by_later_success() {
        let mut speaker = Speaker::new();
        let case = Case::default();
        let probe = case.probe.clone();
        play_shared(&mut speaker, WAV, 1., case).unwrap();
        speaker.stop().unwrap();
        *probe.fault.lock().unwrap() = Fault::Close;
        assert!(speaker.release_current().is_err());
        speaker.collect_retired();
        assert!(speaker.restore_observation().lost);
        // No reset or replacement of Speaker is permitted to clean the witness.
        let _ = play_shared(&mut speaker, WAV, 1., Case::default());
        assert!(speaker.restore_observation().lost);
    }

    // Native synthesis only is replaced; real begin_synthesis/stop/poll/collector run.
    pub(crate) struct TtsProbe {
        status: Mutex<Result<AsyncStatus, String>>,
        cancel_error: std::sync::atomic::AtomicBool,
        status_calls: AtomicUsize,
        cancel_calls: AtomicUsize,
        player_calls: AtomicUsize,
        drops: AtomicUsize,
    }
    impl TtsProbe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                status: Mutex::new(Ok(AsyncStatus::Started)),
                cancel_error: std::sync::atomic::AtomicBool::new(false),
                status_calls: AtomicUsize::new(0),
                cancel_calls: AtomicUsize::new(0),
                player_calls: AtomicUsize::new(0),
                drops: AtomicUsize::new(0),
            })
        }
        pub(crate) fn terminal(&self) {
            *self.status.lock().unwrap() = Ok(AsyncStatus::Canceled);
        }
        pub(crate) fn complete(&self) {
            *self.status.lock().unwrap() = Ok(AsyncStatus::Completed);
        }
        pub(crate) fn calls(&self) -> [usize; 4] {
            [
                &self.status_calls,
                &self.cancel_calls,
                &self.player_calls,
                &self.drops,
            ]
            .map(|v| v.load(Ordering::SeqCst))
        }
    }
    pub(super) struct SyntheticSynthesis(pub(super) Arc<TtsProbe>);
    impl SynthesisOperation for SyntheticSynthesis {
        fn status(&self) -> Result<AsyncStatus, String> {
            self.0.status_calls.fetch_add(1, Ordering::SeqCst);
            self.0.status.lock().unwrap().clone()
        }
        fn cancel(&self) -> Result<(), String> {
            self.0.cancel_calls.fetch_add(1, Ordering::SeqCst);
            if self.0.cancel_error.load(Ordering::SeqCst) {
                Err("synthetic Cancel failure".into())
            } else {
                Ok(())
            }
        }
        fn player(&self) -> Result<PlayerBackend, String> {
            self.0.player_calls.fetch_add(1, Ordering::SeqCst);
            backend(Case::default())
        }
    }
    impl Drop for SyntheticSynthesis {
        fn drop(&mut self) {
            self.0.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    pub(crate) fn begin_shared_tts(speaker: &mut Speaker) -> Arc<TtsProbe> {
        let p = TtsProbe::new();
        speaker
            .begin_synthesis(Box::new(SyntheticSynthesis(p.clone())), 1.)
            .unwrap();
        p
    }

    pub(crate) fn observe_next_shared_tts(speaker: &mut Speaker) -> Arc<TtsProbe> {
        let shared = speaker.shared.as_mut().expect("shared app speaker");
        assert!(shared.next_tts.is_none());
        let probe = TtsProbe::new();
        shared.synthetic_tts_only = true;
        shared.next_tts = Some(probe.clone());
        probe
    }

    #[test]
    fn h_s_tts_cancel_success_waits_for_real_terminal_without_result_adoption() {
        for terminal in [
            AsyncStatus::Canceled,
            AsyncStatus::Completed,
            AsyncStatus::Error,
        ] {
            let mut speaker = Speaker::new();
            let p = begin_shared_tts(&mut speaker);
            assert!(speaker.restore_observation().active);
            speaker.stop().unwrap();
            assert_eq!(p.calls()[1..], [1, 0, 0]);
            let before = speaker.restore_observation();
            assert!(!before.active && before.retiring && !before.lost);
            let calls = p.calls();
            for _ in 0..3 {
                assert_eq!(speaker.restore_observation(), before);
            }
            assert_eq!(p.calls(), calls, "read cannot poll, cancel, adopt, or drop");
            speaker.collect_retired();
            assert!(speaker.restore_observation().retiring);
            assert_eq!(p.calls()[2..], [0, 0]);
            *p.status.lock().unwrap() = Ok(terminal);
            speaker.collect_retired();
            let done = speaker.restore_observation();
            assert!(!done.active && !done.retiring && !done.lost);
            assert_eq!(
                p.calls()[2..],
                [0, 1],
                "retired completion never obtains a player"
            );
        }
    }

    #[test]
    fn h_s_tts_status_failure_keeps_owner_and_sticky_loss_after_later_success() {
        let mut speaker = Speaker::new();
        let p = begin_shared_tts(&mut speaker);
        *p.status.lock().unwrap() = Err("synthetic Status failure".into());
        assert!(speaker.snapshot().is_err());
        assert_eq!(
            p.calls()[2..],
            [0, 0],
            "Status failure must not detach its owner"
        );
        let failed = speaker.restore_observation();
        assert!(failed.lost && failed.retiring);
        p.terminal();
        speaker.collect_retired();
        assert_eq!(p.calls()[2..], [0, 1]);
        let next = begin_shared_tts(&mut speaker);
        speaker.stop().unwrap();
        next.terminal();
        speaker.collect_retired();
        assert!(speaker.restore_observation().lost);
    }

    #[test]
    fn h_s_tts_cancel_error_does_not_release_started_operation() {
        let mut speaker = Speaker::new();
        let p = begin_shared_tts(&mut speaker);
        p.cancel_error.store(true, Ordering::SeqCst);
        assert!(speaker.stop().is_err());
        speaker.collect_retired();
        assert_eq!(p.calls()[2..], [0, 0]);
        assert!(speaker.restore_observation().retiring && speaker.restore_observation().lost);
        p.terminal();
        speaker.collect_retired();
        assert_eq!(p.calls()[2..], [0, 1]);
        assert!(speaker.restore_observation().lost);
    }

    #[test]
    fn h_s_new_tts_before_old_stop_failure_stays_owned_until_terminal() {
        let mut speaker = Speaker::new();
        let old = Case::default();
        let old_probe = old.probe.clone();
        play_shared(&mut speaker, WAV, 1., old).unwrap();
        *old_probe.fault.lock().unwrap() = Fault::Pause;
        let p = TtsProbe::new();
        assert!(speaker
            .begin_synthesis(Box::new(SyntheticSynthesis(p.clone())), 1.)
            .is_err());
        assert_eq!(p.calls()[2..], [0, 0]);
        assert!(speaker.restore_observation().retiring && speaker.restore_observation().lost);
        speaker.collect_retired();
        assert_eq!(p.calls()[2..], [0, 0]);
        p.terminal();
        speaker.collect_retired();
        assert_eq!(p.calls()[2..], [0, 1]);
        assert!(speaker.restore_observation().lost);
    }

    #[test]
    fn h_s_visible_tts_completion_still_adopts_once() {
        let mut speaker = Speaker::new();
        let p = begin_shared_tts(&mut speaker);
        *p.status.lock().unwrap() = Ok(AsyncStatus::Completed);
        assert!(speaker.snapshot().unwrap().loaded);
        assert_eq!(p.calls()[2..], [1, 1]);
        speaker.snapshot().unwrap();
        assert_eq!(p.calls()[2..], [1, 1]);
        speaker.stop().unwrap();
        speaker.release_current().unwrap();
        speaker.collect_retired();
        assert!(!speaker.restore_observation().active);
    }
}
