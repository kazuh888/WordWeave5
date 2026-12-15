use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

#[cfg(all(test, windows))]
#[path = "early_trial_test_support.rs"]
mod early_trial_test_support;

// ET2 author-owned tests. Recorder calls require the parent's ET2-G0 release.
#[cfg(test)]
pub(crate) mod early_trial_startup_tests {
    pub(crate) use super::early_trial_test_support::isolated;
    use super::*;

    #[test]
    fn et2s_active_watch_catches_entry_worker_and_rejects_duplicate() {
        isolated(
            concat!(
                module_path!(),
                "::et2s_active_watch_catches_entry_worker_and_rejects_duplicate"
            )
            .trim_start_matches("wordweave5::"),
            |_| {
                let watch = watch_recording_starts()
                    .expect("watch must be installed before Recorder::start");
                assert_eq!(watch.calls(), 0);
                assert_eq!(
                    Recorder::start().err().as_deref(),
                    Some("ET2: recording start intercepted")
                );
                assert_eq!(
                    watch.calls(),
                    1,
                    "actual entry must increment, never a disconnected zero"
                );
                assert!(
                    watch_recording_starts().is_err(),
                    "duplicate watch must not replace the first"
                );
                let worker = std::thread::spawn(|| Recorder::start().err());
                assert_eq!(
                    worker.join().unwrap().as_deref(),
                    Some("ET2: recording start intercepted")
                );
                assert_eq!(
                    watch.calls(),
                    2,
                    "worker must use the same process-global observer"
                );
                drop(watch);
                let next = watch_recording_starts().expect("normal Drop must release registration");
                assert_eq!(next.calls(), 0);
            },
        );
    }

    #[test]
    fn et2s_unwind_releases_only_owned_watch() {
        isolated(
            "media::early_trial_startup_tests::et2s_unwind_releases_only_owned_watch",
            |_| {
                let result = std::panic::catch_unwind(|| {
                    let watch = watch_recording_starts().unwrap();
                    assert_eq!(
                        Recorder::start().err().as_deref(),
                        Some("ET2: recording start intercepted")
                    );
                    assert_eq!(watch.calls(), 1);
                    panic!("synthetic scoped unwind");
                });
                assert!(result.is_err());
                let watch = watch_recording_starts().expect("unwind must release registration");
                assert_eq!(watch.calls(), 0);
                assert_eq!(
                    Recorder::start().err().as_deref(),
                    Some("ET2: recording start intercepted")
                );
                assert_eq!(watch.calls(), 1);
            },
        );
    }

    #[test]
    fn et2s_poison_is_fail_closed_and_drop_does_not_clear_poison() {
        isolated("media::early_trial_startup_tests::et2s_poison_is_fail_closed_and_drop_does_not_clear_poison", |_| {
            let watch = watch_recording_starts().unwrap();
            assert!(std::thread::spawn(|| {
                let _held = RECORDING_START_WATCH.lock().unwrap();
                panic!("synthetic observer poison");
            }).join().is_err());
            assert!(RECORDING_START_WATCH.is_poisoned());
            assert_eq!(Recorder::start().err().as_deref(), Some("ET2: recording watch poisoned"));
            assert!(watch_recording_starts().is_err());
            drop(watch);
            assert!(RECORDING_START_WATCH.is_poisoned());
            let held = RECORDING_START_WATCH.lock().unwrap_err().into_inner();
            assert!(held.is_none(), "Drop may release only its own registration");
            drop(held);
            assert_eq!(Recorder::start().err().as_deref(), Some("ET2: recording watch poisoned"));
        });
    }
}

use std::{
    io::Cursor,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

mod speech;
#[cfg(not(feature = "early-trial"))]
pub(crate) use speech::HistoryMediaEvents;
pub use speech::{PlaybackSnapshot, Speaker};
pub(crate) use speech::{
    SharedSpeakerObservation, SpeakerAttempt, SpeakerHandler, SpeakerIdentity, SpeakerObservation,
    SpeakerPlayer, SpeakerStart, SpeakerStop, SpeakerWitness,
};

#[cfg(test)]
pub(crate) use speech::c0_speaker_tests;

#[cfg(test)]
use std::sync::atomic::AtomicUsize;

#[cfg(test)]
static RECORDING_START_WATCH: Mutex<Option<Arc<AtomicUsize>>> = Mutex::new(None);

#[cfg(test)]
pub(crate) struct RecordingStartWatch {
    calls: Arc<AtomicUsize>,
}

#[cfg(test)]
pub(crate) fn watch_recording_starts() -> Result<RecordingStartWatch, &'static str> {
    let mut registered = RECORDING_START_WATCH
        .lock()
        .map_err(|_| "ET2: recording watch poisoned")?;
    if registered.is_some() {
        return Err("ET2: recording watch already active");
    }
    let calls = Arc::new(AtomicUsize::new(0));
    *registered = Some(Arc::clone(&calls));
    Ok(RecordingStartWatch { calls })
}

#[cfg(test)]
impl RecordingStartWatch {
    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
impl Drop for RecordingStartWatch {
    fn drop(&mut self) {
        let mut registered = RECORDING_START_WATCH
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if registered
            .as_ref()
            .is_some_and(|calls| Arc::ptr_eq(calls, &self.calls))
        {
            *registered = None;
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RecorderIdentity(Arc<()>);

impl PartialEq for RecorderIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for RecorderIdentity {}
impl std::hash::Hash for RecorderIdentity {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&Arc::as_ptr(&self.0), state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecorderRelease {
    Pending,
    NoStream,
    DropReturned,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecorderOutcome {
    Starting,
    StartFailed,
    Open,
    Captured,
    Failed,
    Dropped,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecorderSnapshot {
    pub(crate) release: RecorderRelease,
    pub(crate) outcome: RecorderOutcome,
    pub(crate) data_gone: bool,
    pub(crate) error_gone: bool,
}
// Neither the history key nor the witness owns samples, errors or callbacks.
#[derive(Default)]
struct RecorderProgress {
    opened: AtomicBool,
    release: OnceLock<RecorderRelease>,
    terminal: OnceLock<RecorderOutcome>,
    data_gone: AtomicBool,
    error_gone: AtomicBool,
    lost: AtomicBool,
}
impl RecorderProgress {
    fn mark_unwind(&self) {
        if std::thread::panicking() {
            self.lost.store(true, Ordering::Release);
        }
    }
}
struct RecorderOperation(Arc<RecorderProgress>);
impl Drop for RecorderOperation {
    fn drop(&mut self) {
        self.0.mark_unwind();
    }
}
#[derive(Clone)]
pub(crate) struct RecorderWitness {
    identity: RecorderIdentity,
    progress: Arc<RecorderProgress>,
}
impl RecorderWitness {
    pub(crate) fn identity(&self) -> RecorderIdentity {
        self.identity.clone()
    }
    pub(crate) fn snapshot(&self) -> RecorderSnapshot {
        let p = &self.progress;
        let outcome = p.terminal.get().copied().unwrap_or_else(|| {
            if p.opened.load(Ordering::Acquire) {
                RecorderOutcome::Open
            } else {
                RecorderOutcome::Starting
            }
        });
        let release = p.release.get().copied().unwrap_or(RecorderRelease::Pending);
        let data_gone = p.data_gone.load(Ordering::Acquire);
        let error_gone = p.error_gone.load(Ordering::Acquire);
        // Callback unwind publishes loss before gone. Acquire it last so
        // a pair of gone flags cannot mask a callback failure.
        let lost = p.lost.load(Ordering::Acquire);
        RecorderSnapshot {
            release: if lost {
                RecorderRelease::Unknown
            } else {
                release
            },
            outcome: if lost {
                RecorderOutcome::Unknown
            } else {
                outcome
            },
            data_gone,
            error_gone,
        }
    }
}
pub(crate) struct RecorderAttempt(RecorderWitness);
enum CallbackGuard {
    Data(Arc<RecorderProgress>),
    Error(Arc<RecorderProgress>),
}
impl CallbackGuard {
    // Force each move closure to own its entire guard.
    fn keep_alive(&self) {}
}
impl Drop for CallbackGuard {
    fn drop(&mut self) {
        let (progress, gone) = match &*self {
            Self::Data(p) => (p, &p.data_gone),
            Self::Error(p) => (p, &p.error_gone),
        };
        progress.mark_unwind();
        gone.store(true, Ordering::Release);
    }
}

#[cfg(test)]
trait TestInput {
    fn play(&self) -> Result<(), String>;
    fn pause(&self) -> Result<(), String>;
}
enum InputBackend {
    Cpal(cpal::Stream),
    #[cfg(test)]
    Fixture(Box<dyn TestInput>),
}
impl InputBackend {
    fn play(&self) -> Result<(), String> {
        match self {
            Self::Cpal(stream) => stream.play().map_err(|e| e.to_string()),
            #[cfg(test)]
            Self::Fixture(stream) => stream.play(),
        }
    }
    fn pause(&self) -> Result<(), String> {
        match self {
            Self::Cpal(stream) => stream.pause().map_err(|e| e.to_string()),
            #[cfg(test)]
            Self::Fixture(stream) => stream.pause(),
        }
    }
}
struct PreparedInput {
    backend: InputBackend,
    samples: Arc<Mutex<CaptureBuffer>>,
    error: Arc<Mutex<Option<String>>>,
    sample_rate: u32,
}
struct RecorderStream {
    backend: Option<InputBackend>,
    witness: RecorderWitness,
    discard_on_drop: bool,
}
impl RecorderStream {
    fn input(&self) -> &InputBackend {
        self.backend.as_ref().expect("backend taken only in Drop")
    }
}
impl Drop for RecorderStream {
    fn drop(&mut self) {
        let p = &self.witness.progress;
        let _operation = RecorderOperation(p.clone());
        p.mark_unwind();
        let Some(backend) = self.backend.take() else {
            p.lost.store(true, Ordering::Release);
            return;
        };
        // CPAL can return without joining. The collector also needs both guards.
        drop(backend);
        let _ = p.release.set(RecorderRelease::DropReturned);
        if self.discard_on_drop {
            let _ = p.terminal.set(RecorderOutcome::Dropped);
        }
    }
}
pub struct Recorder {
    stream: RecorderStream,
    samples: Arc<Mutex<CaptureBuffer>>,
    error: Arc<Mutex<Option<String>>>,
    sample_rate: u32,
}

/// The captured take and a device warning, returned together after callbacks stop.
/// A warning never discards a valid, nonempty partial recording.
pub struct CapturedRecording {
    pub wav: Vec<u8>,
    pub warning: Option<String>,
}

#[derive(Default)]
struct CaptureBuffer {
    samples: Vec<i16>,
    paused: bool,
}

impl CaptureBuffer {
    fn append<T: Copy>(
        &mut self,
        input: &[T],
        channels: usize,
        limit: usize,
        convert: impl Fn(T) -> f32,
    ) {
        if self.paused || channels == 0 {
            return;
        }
        for frame in input.chunks_exact(channels) {
            if self.samples.len() >= limit {
                break;
            }
            let v = frame.iter().map(|s| convert(*s)).sum::<f32>() / frame.len() as f32;
            self.samples
                .push((v.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16);
        }
    }

    fn elapsed(&self, sample_rate: u32) -> Duration {
        if sample_rate == 0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(self.samples.len() as f64 / sample_rate as f64)
    }
}
impl RecorderAttempt {
    pub(crate) fn new() -> Self {
        Self(RecorderWitness {
            identity: RecorderIdentity(Arc::new(())),
            progress: Arc::default(),
        })
    }
    pub(crate) fn witness(&self) -> RecorderWitness {
        self.0.clone()
    }
    pub(crate) fn start(self) -> Result<Recorder, String> {
        self.start_with(Self::prepare)
    }
    fn start_with(
        self,
        build: impl FnOnce([CallbackGuard; 2]) -> Result<PreparedInput, String>,
    ) -> Result<Recorder, String> {
        let p = &self.0.progress;
        let _operation = RecorderOperation(p.clone());
        let guards = [
            CallbackGuard::Data(p.clone()),
            CallbackGuard::Error(p.clone()),
        ];
        let input = Self::build_input(guards, build).inspect_err(|_| {
            let _ = p.release.set(RecorderRelease::NoStream);
            let _ = p.terminal.set(RecorderOutcome::StartFailed);
        })?;
        let mut stream = RecorderStream {
            backend: Some(input.backend),
            witness: self.0.clone(),
            discard_on_drop: false,
        };
        if let Err(e) = stream.input().play() {
            drop(stream);
            let _ = p.terminal.set(RecorderOutcome::StartFailed);
            return Err(format!(
                "録音を開始できません。マイクのプライバシー設定を確認してください: {e}"
            ));
        }
        p.opened.store(true, Ordering::Release);
        stream.discard_on_drop = true;
        Ok(Recorder {
            stream,
            samples: input.samples,
            error: input.error,
            sample_rate: input.sample_rate,
        })
    }
    fn build_input(
        guards: [CallbackGuard; 2],
        build: impl FnOnce([CallbackGuard; 2]) -> Result<PreparedInput, String>,
    ) -> Result<PreparedInput, String> {
        #[cfg(test)]
        {
            let registered = RECORDING_START_WATCH
                .lock()
                .map_err(|_| "ET2: recording watch poisoned".to_owned())?;
            if let Some(calls) = registered.as_ref() {
                calls.fetch_add(1, Ordering::SeqCst);
                return Err("ET2: recording start intercepted".into());
            }
        }
        build(guards)
    }
    fn prepare([data_guard, error_guard]: [CallbackGuard; 2]) -> Result<PreparedInput, String> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("マイクがありません。Windowsの既定の入力デバイスを確認してください。")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let config: cpal::StreamConfig = supported.clone().into();
        let channels = config.channels as usize;
        let sample_rate = config.sample_rate.0;
        if channels == 0 || sample_rate == 0 || sample_rate > 192000 {
            return Err("このマイク形式には対応していません。".into());
        }
        let data = Arc::new(Mutex::new(CaptureBuffer::default()));
        let error = Arc::new(Mutex::new(None));
        let cap = sample_rate as usize * 30;
        macro_rules! stream {
            ($sample:ty,$convert:expr) => {{
                let d = data.clone();
                let err = error.clone();
                device.build_input_stream(
                    &config,
                    move |input: &[$sample], _: &cpal::InputCallbackInfo| {
                        data_guard.keep_alive();
                        if let Ok(mut buffer) = d.lock() {
                            buffer.append(input, channels, cap, $convert);
                        }
                    },
                    move |e| {
                        error_guard.keep_alive();
                        if let Ok(mut x) = err.lock() {
                            *x = Some(e.to_string());
                        }
                    },
                    None,
                )
            }};
        }
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => stream!(f32, |x: f32| x),
            cpal::SampleFormat::I16 => stream!(i16, |x: i16| x as f32 / 32768.0),
            cpal::SampleFormat::U16 => stream!(u16, |x: u16| (x as f32 - 32768.0) / 32768.0),
            _ => return Err("このマイクのサンプル形式には対応していません。".into()),
        }
        .map_err(|e| e.to_string())?;
        Ok(PreparedInput {
            backend: InputBackend::Cpal(stream),
            samples: data,
            error,
            sample_rate,
        })
    }
}
impl Recorder {
    pub fn start() -> Result<Self, String> {
        RecorderAttempt::new().start()
    }
    pub(crate) fn identity(&self) -> RecorderIdentity {
        self.stream.witness.identity()
    }
    /// Duration actually captured; paused wall-clock time adds no silence.
    pub fn elapsed(&self) -> Duration {
        self.samples
            .lock()
            .map(|s| s.elapsed(self.sample_rate))
            .unwrap_or_default()
    }
    pub fn is_paused(&self) -> bool {
        self.samples.lock().map(|s| s.paused).unwrap_or(true)
    }
    pub fn pause(&mut self) -> Result<(), String> {
        if self.is_paused() {
            return Ok(());
        }
        // Gate callbacks before requesting the device pause, including callbacks
        // already queued by WASAPI. Both the gate and samples share this lock.
        self.samples
            .lock()
            .map_err(|_| "録音状態を読み取れません。")?
            .paused = true;
        if let Err(error) = self.stream.input().pause() {
            self.samples
                .lock()
                .map_err(|_| "録音状態を読み取れません。")?
                .paused = false;
            return Err(format!("録音を一時停止できません: {error}"));
        }
        Ok(())
    }
    pub fn resume(&mut self) -> Result<(), String> {
        if !self.is_paused() {
            return Ok(());
        }
        self.stream
            .input()
            .play()
            .map_err(|e| format!("録音を再開できません: {e}"))?;
        self.samples
            .lock()
            .map_err(|_| "録音状態を読み取れません。")?
            .paused = false;
        Ok(())
    }
    /// Releases the input device and discards only this unsaved in-memory take.
    pub fn cancel(self) {
        drop(self);
    }

    pub fn error(&self) -> Option<String> {
        match self.error.lock() {
            Ok(error) => error.clone(),
            Err(_) => Some("録音状態を読み取れません。".into()),
        }
    }

    pub fn level(&self) -> f32 {
        self.samples
            .lock()
            .ok()
            .map(|s| {
                if s.paused {
                    return 0.0;
                }
                s.samples
                    .iter()
                    .rev()
                    .take(1000)
                    .map(|x| (*x as f32 / 32768.0).abs())
                    .fold(0.0, f32::max)
            })
            .unwrap_or(0.0)
    }
    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.finish_with_warning().map(|captured| captured.wav)
    }

    /// Stop callbacks first so a last-moment device failure cannot lose its warning.
    pub fn finish_with_warning(mut self) -> Result<CapturedRecording, String> {
        let operation = RecorderOperation(self.stream.witness.progress.clone());
        self.stream.discard_on_drop = false;
        drop(self.stream);
        let result = (|| {
            let warning = self
                .error
                .lock()
                .map_err(|_| "録音状態を読み取れません。")?
                .clone();
            let samples = self
                .samples
                .lock()
                .map_err(|_| "録音データを読み取れません。")?;
            encode_recording(&samples.samples, self.sample_rate, warning)
        })();
        let _ = operation.0.terminal.set(if result.is_ok() {
            RecorderOutcome::Captured
        } else {
            RecorderOutcome::Failed
        });
        result
    }
}

fn encode_recording(
    samples: &[i16],
    sample_rate: u32,
    warning: Option<String>,
) -> Result<CapturedRecording, String> {
    if sample_rate == 0 {
        return Err("録音のサンプルレートが不正です。".into());
    }
    if samples.is_empty() {
        return Err(warning.unwrap_or_else(|| "録音が短すぎます。".into()));
    }
    // Normal takes retain the existing minimum duration. Recover every available
    // sample after a device error, even when the failure happened immediately.
    if warning.is_none() && samples.len() < sample_rate as usize / 4 {
        return Err("録音が短すぎます。".into());
    }
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec).map_err(|e| e.to_string())?;
        for &sample in samples {
            writer.write_sample(sample).map_err(|e| e.to_string())?;
        }
        writer.finalize().map_err(|e| e.to_string())?;
    }
    Ok(CapturedRecording {
        wav: cursor.into_inner(),
        warning,
    })
}

fn validate_playback_rate(rate: f64) -> Result<f64, String> {
    if !rate.is_finite() || !(0.5..=4.0).contains(&rate) {
        return Err("読み上げ速度は0.5〜4.0倍で指定してください。".into());
    }
    Ok(rate)
}

fn bounded_position(position: f64, duration: f64) -> Result<f64, String> {
    if !position.is_finite() || !duration.is_finite() || duration <= 0.0 {
        return Err("読み上げの再生位置をまだ変更できません。".into());
    }
    Ok(position.clamp(0.0, duration))
}

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(sound: *const u16, module: isize, flags: u32) -> i32;
}

pub fn playback(wav: Vec<u8>, dir: PathBuf) -> Result<(), String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dir.join(format!("playback-{stamp}.wav"));
    std::fs::write(&path, wav).map_err(|e| e.to_string())?;
    let name: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SND_FILENAME | SND_NODEFAULT; synchronous on a dedicated worker thread.
    // `name` remains alive throughout the native call.
    let ok = unsafe { PlaySoundW(name.as_ptr(), 0, 0x00020002) };
    let _ = std::fs::remove_file(path);
    if ok == 0 {
        Err("録音を再生できませんでした。".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod controls_tests {
    use super::*;

    #[test]
    fn device_failure_preserves_all_captured_samples_and_returns_a_warning() {
        let captured =
            encode_recording(&[1, -2, 3], 48000, Some("microphone disconnected".into())).unwrap();
        assert_eq!(captured.warning.as_deref(), Some("microphone disconnected"));
        let mut reader = hound::WavReader::new(Cursor::new(captured.wav)).unwrap();
        assert_eq!(
            reader
                .samples::<i16>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            vec![1, -2, 3]
        );
    }

    #[test]
    fn no_audio_is_not_reported_as_a_successful_recovered_recording() {
        assert!(encode_recording(&[], 48000, Some("microphone disconnected".into())).is_err());
        assert!(encode_recording(&[1, 2, 3], 48000, None).is_err());
    }

    #[test]
    fn playback_speed_rejects_non_finite_and_out_of_range_values() {
        for rate in [f64::NAN, f64::INFINITY, -1.0, 0.49, 4.01] {
            assert!(validate_playback_rate(rate).is_err());
        }
        for rate in [0.5, 0.8, 1.0, 4.0] {
            assert_eq!(validate_playback_rate(rate).unwrap(), rate);
        }
    }

    #[test]
    fn seeking_clamps_to_the_audio_bounds() {
        assert_eq!(bounded_position(-5.0, 12.0).unwrap(), 0.0);
        assert_eq!(bounded_position(17.0, 12.0).unwrap(), 12.0);
        assert_eq!(bounded_position(6.25, 12.0).unwrap(), 6.25);
        assert!(bounded_position(f64::NAN, 12.0).is_err());
        assert!(bounded_position(1.0, 0.0).is_err());
    }

    #[test]
    fn paused_recording_has_no_samples_or_elapsed_gap() {
        let mut capture = CaptureBuffer::default();
        capture.append(&[100i16, 200], 1, 8, |x| x as f32 / 32767.0);
        let before_pause = capture.elapsed(4);
        capture.paused = true;
        capture.append(&[300i16, 400, 500, 600], 1, 8, |x| x as f32 / 32767.0);
        assert_eq!(capture.elapsed(4), before_pause);
        capture.paused = false;
        capture.append(&[700i16, 800], 1, 8, |x| x as f32 / 32767.0);
        assert_eq!(capture.samples, vec![100, 200, 700, 800]);
        assert_eq!(capture.elapsed(4), std::time::Duration::from_secs(1));
    }

    #[test]
    fn recording_cap_counts_frames_and_survives_pause_resume() {
        let mut capture = CaptureBuffer::default();
        capture.append(&[0.25f32, 0.75, 0.5, 0.5], 2, 3, |x| x);
        assert_eq!(capture.samples.len(), 2);
        capture.paused = true;
        capture.append(&[1.0f32; 20], 2, 3, |x| x);
        capture.paused = false;
        capture.append(&[1.0f32; 20], 2, 3, |x| x);
        assert_eq!(capture.samples.len(), 3);
        assert_eq!(capture.elapsed(1), std::time::Duration::from_secs(3));
    }
}

// ACOUSTIC-HISTORY-001 R01: independent synthetic backend, never a native device.
#[cfg(test)]
pub(crate) mod c0_recorder_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    pub(crate) struct Probe {
        pub(crate) plays: AtomicUsize,
        pub(crate) pauses: AtomicUsize,
        pub(crate) drops: AtomicUsize,
        pub(crate) fail_play: AtomicBool,
        pub(crate) fail_pause: AtomicBool,
        guards: Mutex<Vec<CallbackGuard>>,
        buffers: Mutex<Option<Arc<Mutex<CaptureBuffer>>>>,
        live_error: Mutex<Option<std::sync::Weak<Mutex<Option<String>>>>>,
        during_drop: Mutex<Option<RecorderSnapshot>>,
    }
    impl Probe {
        /// Simulates the live error callback without retaining the input owner.
        /// Case.warning independently controls the existing final Drop warning.
        pub(crate) fn set_live_error(&self, message: &str) {
            let error = self
                .live_error
                .lock()
                .unwrap()
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
                .expect("synthetic recorder must still own its error buffer");
            *error.lock().unwrap() = Some(message.to_owned());
        }
        pub(crate) fn calls(&self) -> (usize, usize, usize) {
            (
                self.plays.load(Ordering::SeqCst),
                self.pauses.load(Ordering::SeqCst),
                self.drops.load(Ordering::SeqCst),
            )
        }
        pub(crate) fn release(&self) {
            self.guards.lock().unwrap().clear();
        }
        pub(crate) fn feed(&self, samples: &[i16]) {
            self.buffers
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .append(samples, 1, 16000 * 30, |x| x as f32 / 32767.0);
        }
    }
    pub(crate) struct Case {
        pub(crate) sample_rate: u32,
        pub(crate) samples: Vec<i16>,
        pub(crate) tail: Vec<i16>,
        pub(crate) warning: Option<String>,
        pub(crate) build_error: bool,
        pub(crate) panic_drop: bool,
        pub(crate) hold_guard: Option<usize>,
        pub(crate) probe: Arc<Probe>,
    }
    impl Default for Case {
        fn default() -> Self {
            Self {
                sample_rate: 16000,
                samples: vec![1000; 4000],
                tail: vec![],
                warning: None,
                build_error: false,
                panic_drop: false,
                hold_guard: None,
                probe: Arc::new(Probe::default()),
            }
        }
    }
    struct Input {
        guards: [Option<CallbackGuard>; 2],
        samples: Arc<Mutex<CaptureBuffer>>,
        error: Arc<Mutex<Option<String>>>,
        witness: RecorderWitness,
        case: Case,
    }
    impl TestInput for Input {
        fn play(&self) -> Result<(), String> {
            self.case.probe.plays.fetch_add(1, Ordering::SeqCst);
            if self.case.probe.fail_play.load(Ordering::SeqCst) {
                Err("synthetic play failure".into())
            } else {
                Ok(())
            }
        }
        fn pause(&self) -> Result<(), String> {
            self.case.probe.pauses.fetch_add(1, Ordering::SeqCst);
            if self.case.probe.fail_pause.load(Ordering::SeqCst) {
                Err("synthetic pause failure".into())
            } else {
                Ok(())
            }
        }
    }
    impl Drop for Input {
        fn drop(&mut self) {
            self.case.probe.drops.fetch_add(1, Ordering::SeqCst);
            *self.case.probe.during_drop.lock().unwrap() = Some(self.witness.snapshot());
            self.samples
                .lock()
                .unwrap()
                .samples
                .extend_from_slice(&self.case.tail);
            *self.error.lock().unwrap() = self.case.warning.clone();
            if let Some(i) = self.case.hold_guard {
                self.case
                    .probe
                    .guards
                    .lock()
                    .unwrap()
                    .push(self.guards[i].take().unwrap());
            }
            assert!(!self.case.panic_drop, "synthetic backend Drop panic");
        }
    }
    pub(crate) fn synthetic(attempt: RecorderAttempt, case: Case) -> Result<Recorder, String> {
        let witness = attempt.witness();
        attempt.start_with(move |[data, error_guard]| {
            if case.build_error {
                return Err("synthetic build rejection".into());
            }
            let samples = Arc::new(Mutex::new(CaptureBuffer {
                samples: case.samples.clone(),
                paused: false,
            }));
            let error = Arc::new(Mutex::new(None));
            *case.probe.buffers.lock().unwrap() = Some(samples.clone());
            *case.probe.live_error.lock().unwrap() = Some(Arc::downgrade(&error));
            let sample_rate = case.sample_rate;
            Ok(PreparedInput {
                backend: InputBackend::Fixture(Box::new(Input {
                    guards: [Some(data), Some(error_guard)],
                    samples: samples.clone(),
                    error: error.clone(),
                    witness,
                    case,
                })),
                samples,
                error,
                sample_rate,
            })
        })
    }
    pub(crate) fn pcm(bytes: &[u8]) -> Vec<i16> {
        let mut reader = hound::WavReader::new(Cursor::new(bytes)).unwrap();
        assert_eq!(reader.spec().sample_rate, 16000);
        assert_eq!(reader.spec().channels, 1);
        reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }
    fn released(w: &RecorderWitness) {
        let s = w.snapshot();
        assert!(matches!(s.release, RecorderRelease::DropReturned));
        assert!(s.data_gone && s.error_gone);
    }
    #[test]
    fn r01_finish_reads_tail_and_warning_only_after_backend_drop() {
        let a = RecorderAttempt::new();
        let w = a.witness();
        let case = Case {
            samples: vec![11],
            tail: vec![22, -33],
            warning: Some("private device warning".into()),
            ..Case::default()
        };
        let p = case.probe.clone();
        let r = synthetic(a, case).unwrap();
        assert!(matches!(w.snapshot().outcome, RecorderOutcome::Open));
        let take = r.finish_with_warning().unwrap();
        assert_eq!(pcm(&take.wav), vec![11, 22, -33]);
        assert_eq!(take.warning.as_deref(), Some("private device warning"));
        assert!(!matches!(
            p.during_drop.lock().unwrap().as_ref().unwrap().release,
            RecorderRelease::DropReturned
        ));
        released(&w);
        assert!(matches!(w.snapshot().outcome, RecorderOutcome::Captured));
        assert_eq!(p.calls(), (1, 0, 1));
    }
    #[test]
    fn r01_build_rejection_and_play_failure_have_distinct_release_evidence() {
        for build in [true, false] {
            let a = RecorderAttempt::new();
            let w = a.witness();
            let case = Case {
                build_error: build,
                ..Case::default()
            };
            let p = case.probe.clone();
            p.fail_play.store(true, Ordering::SeqCst);
            assert!(synthetic(a, case).is_err());
            let s = w.snapshot();
            assert!(matches!(s.outcome, RecorderOutcome::StartFailed));
            assert!(s.data_gone && s.error_gone);
            if build {
                assert!(matches!(s.release, RecorderRelease::NoStream));
                assert_eq!(p.calls(), (0, 0, 0));
            } else {
                assert!(matches!(s.release, RecorderRelease::DropReturned));
                assert_eq!(p.calls(), (1, 0, 1));
            }
        }
    }
    #[test]
    fn r01_normal_minimum_empty_and_short_finish_preserve_exact_pcm() {
        for len in [0, 3999, 4000, 4001] {
            let a = RecorderAttempt::new();
            let w = a.witness();
            let r = synthetic(
                a,
                Case {
                    samples: vec![123; len],
                    ..Case::default()
                },
            )
            .unwrap();
            let result = r.finish();
            released(&w);
            if len < 4000 {
                assert!(result.is_err());
                assert!(matches!(w.snapshot().outcome, RecorderOutcome::Failed));
            } else {
                assert_eq!(pcm(&result.unwrap()), vec![123; len]);
                assert!(matches!(w.snapshot().outcome, RecorderOutcome::Captured));
            }
        }
    }
    #[test]
    fn r01_cancel_and_direct_drop_release_once_without_claiming_capture() {
        for cancel in [true, false] {
            let a = RecorderAttempt::new();
            let w = a.witness();
            let case = Case::default();
            let p = case.probe.clone();
            let r = synthetic(a, case).unwrap();
            if cancel {
                r.cancel();
            } else {
                drop(r);
            }
            released(&w);
            assert!(matches!(w.snapshot().outcome, RecorderOutcome::Dropped));
            assert_eq!(p.calls(), (1, 0, 1));
        }
    }
    #[test]
    fn r01_each_retained_callback_prevents_complete_release() {
        for i in [0, 1] {
            let a = RecorderAttempt::new();
            let w = a.witness();
            let case = Case {
                hold_guard: Some(i),
                ..Case::default()
            };
            let p = case.probe.clone();
            synthetic(a, case).unwrap().cancel();
            let guards = std::mem::take(&mut *p.guards.lock().unwrap());
            let (tx, rx) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                let _ = rx.recv_timeout(Duration::from_secs(5));
                drop(guards);
            });
            let observed = w.snapshot();
            // Release and join before assertions: assertion failures cannot strand the fixture.
            tx.send(()).unwrap();
            thread.join().unwrap();
            assert_eq!(observed.data_gone, i != 0);
            assert_eq!(observed.error_gone, i != 1);
            released(&w);
        }
    }
    #[test]
    fn r01_drop_panic_and_outer_unwind_never_publish_success() {
        for backend_panic in [true, false] {
            let a = RecorderAttempt::new();
            let w = a.witness();
            let r = synthetic(
                a,
                Case {
                    panic_drop: backend_panic,
                    ..Case::default()
                },
            )
            .unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _r = r;
                if !backend_panic {
                    panic!("synthetic owner unwind");
                }
            }));
            assert!(result.is_err());
            let s = w.snapshot();
            assert!(
                matches!(s.release, RecorderRelease::Unknown)
                    || matches!(s.outcome, RecorderOutcome::Unknown)
            );
        }
    }
    #[test]
    fn r01_pause_resume_failure_retry_and_observation_preserve_gate_and_samples() {
        let a = RecorderAttempt::new();
        let w = a.witness();
        let case = Case::default();
        let p = case.probe.clone();
        let mut r = synthetic(a, case).unwrap();
        p.fail_pause.store(true, Ordering::SeqCst);
        assert!(r.pause().is_err());
        assert!(!r.is_paused());
        p.feed(&[111]);
        p.fail_pause.store(false, Ordering::SeqCst);
        r.pause().unwrap();
        p.feed(&[222]);
        p.fail_play.store(true, Ordering::SeqCst);
        assert!(r.resume().is_err());
        assert!(r.is_paused());
        p.feed(&[333]);
        p.fail_play.store(false, Ordering::SeqCst);
        r.resume().unwrap();
        p.feed(&[444]);
        let calls = p.calls();
        for _ in 0..5 {
            w.snapshot();
            r.level();
            r.elapsed();
        }
        assert_eq!(p.calls(), calls);
        assert_eq!(calls, (3, 2, 0));
        let take = r.finish_with_warning().unwrap();
        let mut expected = vec![1000; 4000];
        expected.extend([111, 444]);
        assert_eq!(pcm(&take.wav), expected);
        released(&w);
    }
}
