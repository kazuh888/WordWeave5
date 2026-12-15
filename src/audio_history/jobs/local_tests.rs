//! Local job acceptance and persistence regressions.
use super::*;
use crate::store::{Progress, ProgressCheckpoint, ProgressFaultError, ProgressHistoryHead};
use acoustic_analysis::{
    AnalysisError, AnalysisErrorKind, EngineIdentity, MissingReason, MonoPcm, PitchBackend,
    PitchProfile, PitchTrack, SampleValue, TimedValue,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const CAP: usize = 64 * 1024 * 1024;
const REFERENCE: &str = "A fixed reference.\n固定参照";
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub(super) enum LocalEvent {
    DecodeStart {
        deadline: Instant,
        budget: usize,
    },
    RunningVerified,
    BeforeCopy {
        bytes: u64,
    },
    BackendInit {
        deadline: Instant,
    },
    Analyze {
        deadline: Instant,
    },
    Buffers {
        phase: &'static str,
        allocations: Vec<(usize, usize)>,
    },
    Finish,
}
#[derive(Clone, Copy)]
enum Backend {
    Voiced,
    Unvoiced,
    Invalid,
    Error(AnalysisErrorKind),
}
#[derive(Default)]
struct Hooks {
    events: Vec<LocalEvent>,
    backend: Option<Backend>,
    deadline: Option<Instant>,
    evidence: Option<(bool, bool)>,
    now: Option<RecordedAt>,
    fail_history: Option<HistoryCheckpoint>,
    fail_progress: Option<ProgressCheckpoint>,
    fail_worker: Option<jobs_tests::WorkerPoint>,
    seen_history: Vec<HistoryCheckpoint>,
    seen_progress: Vec<ProgressCheckpoint>,
    seen_worker: Vec<jobs_tests::WorkerPoint>,
    on_event: Option<Box<dyn FnMut(&LocalEvent)>>,
    extracts: Arc<AtomicU64>,
}
thread_local! { static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) }; }
fn hooked<T>(hooks: Hooks, f: impl FnOnce() -> T) -> (T, Hooks) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            HOOKS.with(|s| {
                s.borrow_mut().take();
            });
        }
    }
    HOOKS.with(|s| {
        assert!(s.borrow().is_none());
        *s.borrow_mut() = Some(hooks);
    });
    let reset = Reset;
    let value = f();
    let result = HOOKS.with(|s| s.borrow_mut().take().unwrap());
    drop(reset);
    (value, result)
}
pub(super) fn event(event: LocalEvent) {
    // Remove callback while invoking: it may change test faults at a real boundary.
    let mut callback = HOOKS.with(|s| {
        s.borrow_mut().as_mut().and_then(|h| {
            h.events.push(event.clone());
            h.on_event.take()
        })
    });
    if let Some(f) = &mut callback {
        f(&event);
    }
    HOOKS.with(|s| {
        if let Some(h) = s.borrow_mut().as_mut() {
            h.on_event = callback;
        }
    });
}
pub(super) fn test_deadline() -> Option<Instant> {
    HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.deadline))
}
pub(super) fn test_now() -> Option<RecordedAt> {
    HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.now))
}
pub(super) fn test_stop_evidence() -> Option<(bool, bool)> {
    HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.evidence))
}
pub(super) fn history_checkpoint(p: HistoryCheckpoint) -> Result<(), HistoryError> {
    HOOKS.with(|s| {
        if let Some(h) = s.borrow_mut().as_mut() {
            h.seen_history.push(p);
        }
    });
    if HOOKS.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.fail_history == Some(p))
    }) {
        Err(HistoryError {
            kind: HistoryErrorKind::Io,
        })
    } else {
        Ok(())
    }
}
pub(super) fn progress_checkpoint(p: ProgressCheckpoint) -> Result<(), ProgressFaultError> {
    HOOKS.with(|s| {
        if let Some(h) = s.borrow_mut().as_mut() {
            h.seen_progress.push(p);
        }
    });
    if HOOKS.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|h| h.fail_progress == Some(p))
    }) {
        Err(ProgressFaultError::Io)
    } else {
        Ok(())
    }
}
pub(super) fn worker_checkpoint(p: jobs_tests::WorkerPoint) -> Result<(), HistoryError> {
    let fail = HOOKS.with(|s| {
        if let Some(h) = s.borrow_mut().as_mut() {
            h.seen_worker.push(p);
            h.fail_worker == Some(p)
        } else {
            false
        }
    });
    if fail {
        Err(HistoryError {
            kind: HistoryErrorKind::Io,
        })
    } else {
        Ok(())
    }
}
pub(super) fn test_backend() -> Option<Box<dyn PitchBackend>> {
    HOOKS.with(|s| {
        let h = s.borrow();
        let h = h.as_ref()?;
        Some(Box::new(FakePitch(h.backend?, h.extracts.clone())) as Box<dyn PitchBackend>)
    })
}
struct FakePitch(Backend, Arc<AtomicU64>);
impl PitchBackend for FakePitch {
    fn identity(&self) -> Option<EngineIdentity> {
        Some(EngineIdentity {
            name: "synthetic-pitch".into(),
            version: "fixture-1".into(),
            binary_sha256: None,
            script_sha256: None,
        })
    }
    fn extract(
        &self,
        pcm: MonoPcm<'_>,
        _: &PitchProfile,
        _: Instant,
        _: &CancellationToken,
    ) -> Result<PitchTrack, AnalysisError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        let value = match self.0 {
            Backend::Error(kind) => return Err(AnalysisError { kind }),
            Backend::Voiced => SampleValue::Finite(200.0),
            Backend::Unvoiced => SampleValue::Missing(MissingReason::Unvoiced),
            Backend::Invalid => SampleValue::Finite(f64::NAN),
        };
        assert!(!pcm.samples.is_empty());
        Ok(PitchTrack {
            frames: vec![TimedValue {
                time_seconds: 0.01,
                value,
            }],
        })
    }
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let n = SERIAL.fetch_add(1, Ordering::Relaxed);
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("ww5-l-author-{}-{tick}-{n}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn open(&self) -> Storage {
        Storage::at(self.0.join("host")).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn hash(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&crate::assets::sha256(bytes).unwrap()).unwrap()
}
fn wav(sample: i16, frames: usize) -> (Vec<u8>, Vec<u8>) {
    let pcm: Vec<u8> = (0..frames).flat_map(|_| sample.to_le_bytes()).collect();
    // JUNK proves L uses the RIFF data range rather than a fixed 44-byte offset.
    let mut b = b"RIFF".to_vec();
    b.extend((48 + pcm.len() as u32).to_le_bytes());
    b.extend(b"WAVEJUNK");
    b.extend(4u32.to_le_bytes());
    b.extend([7, 8, 9, 10]);
    b.extend(b"fmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend(16000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend((pcm.len() as u32).to_le_bytes());
    b.extend(&pcm);
    (b, pcm)
}
fn save_audio(store: &Storage, audio: qwen_audio::AudioInput) -> SavedTrial {
    let capture = CaptureProfile {
        device: None,
        distance: None,
        gain: None,
        environment: None,
        confirmed_at: None,
        version: hash(br#"{"device":null,"distance":null,"gain":null,"environment":null}"#),
    };
    let metadata = DraftMetadata {
        source: SourceTag {
            host: "wordweave5".into(),
            id: "synthetic-l".into(),
            version: hash(b"lesson").as_str().into(),
        },
        reference: REFERENCE.into(),
        origin: if audio.wire_format() == "wav" {
            Origin::CapturedWav
        } else {
            Origin::Imported
        },
        warnings: if audio.wire_format() == "wav" {
            vec![CaptureWarning::PartialRecording]
        } else {
            vec![]
        },
        capture,
        claim: PracticeClaim::Reference,
    };
    let mut worker = HistoryWorker::for_store(store).unwrap();
    let attempt = worker
        .freeze(SaveDraft::new(audio, metadata).unwrap())
        .unwrap();
    committed(worker.persist(&attempt, &AtomicBool::new(false)))
}
fn setup(sample: i16, frames: usize) -> (Temp, Storage, SavedTrial, Vec<u8>, Vec<u8>) {
    let temp = Temp::new();
    let store = temp.open();
    let mut progress = Progress::default();
    progress
        .japanese_drafts
        .insert("keep".into(), "既存下書き".into());
    progress.study_seconds.insert("2026-12-15".into(), 31);
    store.save_progress(&progress).unwrap();
    let (bytes, pcm) = wav(sample, frames);
    let saved = save_audio(
        &store,
        qwen_audio::AudioInput::parse(bytes.clone()).unwrap(),
    );
    (temp, store, saved, bytes, pcm)
}
fn committed(report: PersistReport) -> SavedTrial {
    assert!(!report.cleanup_warning);
    match report.outcome {
        PersistOutcome::Committed(s) => s,
        _ => panic!("verified commit required"),
    }
}
fn prepare(worker: &mut HistoryWorker, saved: &SavedTrial, c: &JobControl) -> StartedLocal {
    let prepare_started = Instant::now();
    match worker.prepare_local(saved, c) {
        Ok(s) => s,
        Err(stop) => panic!(
            "prepare must succeed: cause={:?}, running={}, stopped={}, cleanup_warning={}, elapsed={:?}",
            stop.cause,
            stop.running().is_some(),
            stop.stopped(),
            stop.cleanup_warning(),
            prepare_started.elapsed(),
        ),
    }
}
fn counts(h: &Hooks) -> (usize, usize, usize) {
    (
        h.events
            .iter()
            .filter(|e| matches!(e, LocalEvent::DecodeStart { .. }))
            .count(),
        h.events
            .iter()
            .filter(|e| matches!(e, LocalEvent::BackendInit { .. }))
            .count(),
        h.events
            .iter()
            .filter(|e| matches!(e, LocalEvent::Analyze { .. }))
            .count(),
    )
}
fn persist_completion(worker: &mut HistoryWorker, c: &LocalCompletion) -> SavedTrial {
    let a = worker.terminal_attempt(c).unwrap();
    committed(worker.persist(&a, &AtomicBool::new(false)))
}
fn assert_preserved(store: &Storage, saved: &SavedTrial, original: &[u8]) {
    let current = HistoryWorker::for_store(store)
        .unwrap()
        .load_saved(saved.trial_id())
        .unwrap();
    assert_eq!(current.trial().input, saved.trial().input);
    assert_eq!(
        HistoryReader::new(store)
            .read_original(&current.trial().input.audio.original)
            .unwrap(),
        original
    );
    let p = store.read_progress().unwrap();
    assert_eq!(p.japanese_drafts["keep"], "既存下書き");
    assert_eq!(p.study_seconds["2026-12-15"], 31);
}

#[test]
fn lj03_running_is_real_before_analysis_and_terminal_survives_reopen() {
    let (temp, store, saved, original, pcm) = setup(8192, 8000);
    let id = saved.trial_id().clone();
    let mut w = HistoryWorker::for_store(&store).unwrap();
    let (run_id, h) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let control = JobControl::new(7, 0);
            let started = prepare(&mut w, &saved, &control);
            let running = started.run().clone();
            assert_eq!(running.state, AnalysisRunState::Running);
            assert_eq!(running.pcm, hash(&pcm));
            let latest = w.load_saved(&id).unwrap();
            let actual = HistoryReader::new(&store)
                .read_analysis(latest.trial(), &running.id)
                .unwrap();
            assert_eq!(actual.run, running);
            assert!(actual.result.is_none());
            HOOKS.with(|s| {
                let s = s.borrow();
                assert_eq!(counts(s.as_ref().unwrap()), (1, 0, 0));
            });
            let completion = measure_local(started, None, &control);
            assert!(completion.stopped() && !completion.cleanup_warning());
            assert_eq!(completion.run().id, running.id);
            let report = completion.report().expect("actual Rust analysis");
            report.validate().unwrap();
            assert_eq!(report.measures.duration_seconds, 1.0);
            match report.measures.rms_dbfs {
                SampleValue::Finite(v) => assert!((v - (-12.041199826559248)).abs() < 1e-9),
                _ => panic!("finite RMS"),
            }
            assert_eq!(report.measures.pitch.median_hz, SampleValue::Finite(200.0));
            assert_eq!(report.pitch_engine.as_ref().unwrap().version, "fixture-1");
            let terminal = persist_completion(&mut w, &completion);
            assert_eq!(terminal.trial().analysis.len(), 1);
            running.id
        },
    );
    assert_eq!(counts(&h), (1, 1, 1));
    assert_eq!(h.extracts.load(Ordering::SeqCst), 1);
    let before_backend = h
        .events
        .iter()
        .position(|e| matches!(e, LocalEvent::RunningVerified))
        .unwrap();
    let init = h
        .events
        .iter()
        .position(|e| matches!(e, LocalEvent::BackendInit { .. }))
        .unwrap();
    assert!(before_backend < init);
    assert_preserved(&store, &saved, &original);
    drop(w);
    drop(saved);
    drop(store);
    let reopened = temp.open();
    let saved = HistoryWorker::for_store(&reopened)
        .unwrap()
        .load_saved(&id)
        .unwrap();
    let result = HistoryReader::new(&reopened)
        .read_analysis(saved.trial(), &run_id)
        .unwrap();
    assert_eq!(result.run.state, AnalysisRunState::Complete);
    assert!(result.result.is_some());
}

#[test]
fn lj03_missing_short_silent_unvoiced_and_engine_failures_keep_rust_measures() {
    for (sample, frames, backend, missing) in [
        (8192, 8000, None, MissingReason::BackendUnavailable),
        (0, 8000, Some(Backend::Unvoiced), MissingReason::Unvoiced),
        (8192, 1, Some(Backend::Voiced), MissingReason::TooShort),
        (
            8192,
            8000,
            Some(Backend::Error(AnalysisErrorKind::BackendFailed)),
            MissingReason::BackendFailed,
        ),
        (
            8192,
            8000,
            Some(Backend::Error(AnalysisErrorKind::InvalidOutput)),
            MissingReason::InvalidOutput,
        ),
        (
            8192,
            8000,
            Some(Backend::Invalid),
            MissingReason::InvalidOutput,
        ),
    ] {
        let (_t, store, saved, original, _) = setup(sample, frames);
        let mut w = HistoryWorker::for_store(&store).unwrap();
        hooked(
            Hooks {
                backend,
                ..Default::default()
            },
            || {
                let c = JobControl::new(1, 0);
                let started = prepare(&mut w, &saved, &c);
                let completion = measure_local(started, None, &c);
                let terminal = persist_completion(&mut w, &completion);
                let view = HistoryReader::new(&store)
                    .read_analysis(terminal.trial(), &completion.run().id)
                    .unwrap();
                assert_eq!(view.run.state, AnalysisRunState::Partial);
                let report = view.result.unwrap();
                assert_eq!(
                    report.measures.pitch.median_hz,
                    SampleValue::Missing(missing)
                );
                assert_eq!(report.measures.duration_seconds, frames as f64 / 8000.0);
                if sample == 0 {
                    assert_eq!(report.measures.rms_dbfs, SampleValue::DigitalSilence);
                }
                assert_preserved(&store, &saved, &original);
            },
        );
    }
}

#[test]
fn lj03_uncommitted_running_never_initializes_or_measures() {
    let (_t, store, saved, original, _) = setup(8192, 8000);
    let (_, h) = hooked(
        Hooks {
            fail_history: Some(HistoryCheckpoint::BeforeIntent),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let err = match w.prepare_local(&saved, &JobControl::new(1, 0)) {
                Err(e) => e,
                Ok(_) => panic!("fault must block Running"),
            };
            assert!(err.running().is_none());
            assert!(err.stopped());
            assert!(w
                .load_saved(saved.trial_id())
                .unwrap()
                .trial()
                .analysis
                .is_empty());
            assert_preserved(&store, &saved, &original);
        },
    );
    assert_eq!(counts(&h), (1, 0, 0));
}

#[test]
fn lj03_whole_analysis_failures_have_no_partial_result() {
    for (kind, state) in [
        (AnalysisErrorKind::Cancelled, AnalysisRunState::Cancelled),
        (AnalysisErrorKind::TimedOut, AnalysisRunState::TimedOut),
        (AnalysisErrorKind::ResourceLimit, AnalysisRunState::Failed),
        (AnalysisErrorKind::InvalidInput, AnalysisRunState::Failed),
        (
            AnalysisErrorKind::UnsupportedProfile,
            AnalysisRunState::Failed,
        ),
    ] {
        let (_t, store, saved, _, _) = setup(8192, 8000);
        hooked(
            Hooks {
                backend: Some(Backend::Error(kind)),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let c = JobControl::new(1, 0);
                let started = prepare(&mut w, &saved, &c);
                let completion = measure_local(started, None, &c);
                assert!(completion.report().is_none());
                assert_eq!(completion.run().state, state);
                let terminal = persist_completion(&mut w, &completion);
                let v = HistoryReader::new(&store)
                    .read_analysis(terminal.trial(), &completion.run().id)
                    .unwrap();
                assert!(v.result.is_none() && v.run.result.is_none());
                assert!(v.run.failure.is_some());
            },
        );
    }
}

#[test]
fn lj03_cancellation_after_running_keeps_same_run_and_no_report() {
    let (_t, store, saved, original, _) = setup(8192, 8000);
    let (_, h) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let c = JobControl::new(1, 0);
            let started = prepare(&mut w, &saved, &c);
            let id = started.run().id.clone();
            c.cancel();
            let result = measure_local(started, None, &c);
            assert_eq!(result.run().id, id);
            assert_eq!(result.run().state, AnalysisRunState::Cancelled);
            assert!(result.report().is_none());
            assert!(result.stopped());
            persist_completion(&mut w, &result);
            assert_preserved(&store, &saved, &original);
        },
    );
    assert_eq!(counts(&h).1, 0);
    assert_eq!(counts(&h).2, 0);
}

// Isolate the two-second deadline from unrelated process-wide writer contention.
fn isolated_deadline_case(case: &str, body: impl FnOnce()) {
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    struct ChildFixture {
        child: Child,
        temp: Option<Temp>,
        reaped: bool,
    }
    impl Drop for ChildFixture {
        fn drop(&mut self) {
            if !self.reaped {
                let _ = self.child.kill();
                self.reaped = self.child.wait().is_ok();
            }
            if !self.reaped {
                // Do not remove a directory that an unconfirmed child may use.
                if let Some(temp) = self.temp.take() {
                    eprintln!("unconfirmed child; retained fixture: {}", temp.0.display());
                    std::mem::forget(temp);
                }
            }
            // Otherwise Temp drops after the child has been reaped, even on panic.
        }
    }

    const ENV: &str = "WW5_LJ03_DEADLINE_CHILD";
    if std::env::var(ENV).as_deref() == Ok(case) {
        body();
        println!("\nWW5_LJ03_DEADLINE_CHILD_OK:{case}");
        return;
    }

    // Match the existing store.rs isolated-test watchdog, not the job budget.
    // The unchanged body creates its two-second deadline after setup.
    let temp = Temp::new();
    let stdout_path = temp.0.join("child.stdout.log");
    let stderr_path = temp.0.join("child.stderr.log");
    let stdout_file = std::fs::File::create(&stdout_path).unwrap();
    let stderr_file = std::fs::File::create(&stderr_path).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args([case, "--exact", "--nocapture"])
        .env(ENV, case)
        .env("TMP", &temp.0)
        .env("TEMP", &temp.0)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .unwrap();
    let mut fixture = ChildFixture {
        child,
        temp: Some(temp),
        reaped: false,
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut timed_out = false;
    let mut process_errors = Vec::new();
    loop {
        match fixture.child.try_wait() {
            Ok(Some(_)) => {
                fixture.reaped = true;
                break;
            }
            Ok(None) => {}
            Err(error) => {
                process_errors.push(format!("try_wait: {error}"));
                break;
            }
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !fixture.reaped {
        if let Err(error) = fixture.child.kill() {
            process_errors.push(format!("kill: {error}"));
        }
    }
    // Always attempt wait, including try_wait/kill failures; do not unwrap early.
    let status = fixture.child.wait();
    match &status {
        Ok(_) => fixture.reaped = true,
        Err(error) => process_errors.push(format!("wait: {error}")),
    }
    let stdout = std::fs::read(&stdout_path).unwrap();
    let stderr = std::fs::read(&stderr_path).unwrap();
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    let cleanup = if fixture.reaped {
        let temp = fixture.temp.take().unwrap();
        let path = temp.0.clone();
        drop(temp);
        match path.try_exists() {
            Ok(false) => Ok(()),
            Ok(true) => Err(std::io::Error::other(
                "fixture directory remains after cleanup",
            )),
            Err(error) => Err(error),
        }
    } else {
        Err(std::io::Error::other("child termination unconfirmed"))
    };
    assert!(
        process_errors.is_empty(),
        "child process errors: {process_errors:?}\n{stdout}\n{stderr}"
    );
    assert!(
        cleanup.is_ok(),
        "fixture cleanup: {cleanup:?}\n{stdout}\n{stderr}"
    );
    assert!(
        !timed_out,
        "child timeout killed/reaped\n{stdout}\n{stderr}"
    );
    assert!(status.unwrap().success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("running 1 test")
            && stdout.contains("1 passed; 0 failed; 0 ignored")
            && stdout
                .lines()
                .any(|line| line == format!("WW5_LJ03_DEADLINE_CHILD_OK:{case}")),
        "child must execute exactly the requested body\n{stdout}\n{stderr}"
    );
}

#[test]
fn lj03_running_and_measure_share_the_original_absolute_deadline() {
    const CASE: &str = "audio_history::jobs::local_tests::lj03_running_and_measure_share_the_original_absolute_deadline";
    isolated_deadline_case(CASE, || {
        let (_t, store, saved, _, _) = setup(8192, 8000);
        let deadline = Instant::now() + Duration::from_secs(2);
        let (_, h) = hooked(
            Hooks {
                deadline: Some(deadline),
                backend: Some(Backend::Voiced),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let c = JobControl::new(1, 0);
                let started = prepare(&mut w, &saved, &c);
                assert_eq!(started.deadline(), deadline);
                let result = measure_local(started, None, &c);
                assert!(result.report().is_some());
            },
        );
        for e in h.events {
            match e {
                LocalEvent::DecodeStart { deadline: d, .. }
                | LocalEvent::BackendInit { deadline: d }
                | LocalEvent::Analyze { deadline: d } => assert!(d <= deadline),
                _ => {}
            }
        }
    });
}

#[test]
fn lj03_expiry_after_running_does_not_restart_a_sixty_second_budget() {
    const CASE: &str = "audio_history::jobs::local_tests::lj03_expiry_after_running_does_not_restart_a_sixty_second_budget";
    isolated_deadline_case(CASE, || {
        let (_t, store, saved, _, _) = setup(8192, 8000);
        let deadline = Instant::now() + Duration::from_secs(2);
        let (_, h) = hooked(
            Hooks {
                deadline: Some(deadline),
                backend: Some(Backend::Voiced),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let c = JobControl::new(1, 0);
                let started = prepare(&mut w, &saved, &c);
                assert!(Instant::now() < deadline, "fixture reached Running in time");
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                let completion = measure_local(started, None, &c);
                assert_eq!(completion.run().state, AnalysisRunState::TimedOut);
                assert!(completion.report().is_none());
                assert!(completion.stopped());
            },
        );
        assert_eq!(counts(&h), (1, 0, 0));
    });
}

#[test]
fn lj03_cleanup_warning_is_distinct_from_unconfirmed_stop() {
    for evidence in [(true, true), (false, true), (false, false)] {
        let (_t, store, saved, _, _) = setup(8192, 8000);
        hooked(
            Hooks {
                backend: Some(Backend::Voiced),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let c = JobControl::new(1, 0);
                let started = prepare(&mut w, &saved, &c);
                HOOKS.with(|s| s.borrow_mut().as_mut().unwrap().evidence = Some(evidence));
                let completion = measure_local(started, None, &c);
                assert_eq!(completion.stopped(), evidence.0);
                assert_eq!(completion.cleanup_warning(), evidence.1);
                if !evidence.0 {
                    assert!(completion.report().is_none());
                    assert!(w.terminal_attempt(&completion).is_err());
                } else {
                    assert!(completion.report().is_some());
                }
            },
        );
    }
}

#[test]
fn lj04_terminal_save_retries_never_redecode_or_remeasure() {
    for (history, progress) in [
        (Some(HistoryCheckpoint::BeforeIntent), None),
        (Some(HistoryCheckpoint::AfterObject { index: 0 }), None),
        (None, Some(ProgressCheckpoint::AfterPointer)),
    ] {
        let (_t, store, saved, original, _) = setup(8192, 8000);
        let (_, h) = hooked(
            Hooks {
                backend: Some(Backend::Voiced),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let c = JobControl::new(1, 0);
                let started = prepare(&mut w, &saved, &c);
                let completion = measure_local(started, None, &c);
                let attempt = w.terminal_attempt(&completion).unwrap();
                let operation = attempt.operation().clone();
                let request = attempt.request_hash().clone();
                let run = completion.run().clone();
                let json = serde_json::to_vec(completion.report().unwrap()).unwrap();
                HOOKS.with(|s| {
                    let mut s = s.borrow_mut();
                    let h = s.as_mut().unwrap();
                    h.fail_history = history;
                    h.fail_progress = progress;
                });
                let first = w.persist(&attempt, &AtomicBool::new(false));
                HOOKS.with(|s| {
                    let s = s.borrow();
                    let h = s.as_ref().unwrap();
                    if let Some(p) = history {
                        assert!(h.seen_history.contains(&p), "fault boundary reached");
                    }
                    if let Some(p) = progress {
                        assert!(h.seen_progress.contains(&p), "fault boundary reached");
                    }
                });
                if progress.is_none() {
                    assert!(!matches!(first.outcome, PersistOutcome::Committed(_)));
                }
                HOOKS.with(|s| {
                    let mut s = s.borrow_mut();
                    let h = s.as_mut().unwrap();
                    h.fail_history = None;
                    h.fail_progress = None;
                });
                let terminal = committed(w.persist(&attempt, &AtomicBool::new(false)));
                assert_eq!(attempt.operation(), &operation);
                assert_eq!(attempt.request_hash(), &request);
                let actual = HistoryReader::new(&store)
                    .read_analysis(terminal.trial(), &run.id)
                    .unwrap();
                assert_eq!(actual.run, run);
                assert_eq!(serde_json::to_vec(&actual.result.unwrap()).unwrap(), json);
                assert_eq!(terminal.trial().analysis.len(), 1);
                assert_preserved(&store, &saved, &original);
            },
        );
        assert_eq!(counts(&h), (1, 1, 1));
        assert_eq!(h.extracts.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn lj04_explicit_reanalysis_adds_a_run_preserving_first_result_and_trial_count() {
    let (_t, store, saved, original, _) = setup(8192, 8000);
    hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let c = JobControl::new(1, 0);
            let first = measure_local(prepare(&mut w, &saved, &c), None, &c);
            let after_first = persist_completion(&mut w, &first);
            let first_json = serde_json::to_vec(
                &HistoryReader::new(&store)
                    .read_analysis(after_first.trial(), &first.run().id)
                    .unwrap()
                    .result,
            )
            .unwrap();
            let second_control = JobControl::new(2, 0);
            let second = measure_local(
                prepare(&mut w, &after_first, &second_control),
                None,
                &second_control,
            );
            let after_second = persist_completion(&mut w, &second);
            assert_ne!(first.run().id, second.run().id);
            assert_eq!(after_second.trial().analysis.len(), 2);
            let old = HistoryReader::new(&store)
                .read_analysis(after_second.trial(), &first.run().id)
                .unwrap();
            assert_eq!(serde_json::to_vec(&old.result).unwrap(), first_json);
            let root = ProgressHistoryHead.read_current(&store).unwrap();
            let snapshot = HistoryReader::new(&store).read_snapshot(root.as_ref());
            assert_eq!(snapshot.trials.len(), 1);
            assert!(snapshot.diagnostics.is_empty());
            assert_preserved(&store, &saved, &original);
        },
    );
}

#[test]
fn lj04_reopen_does_not_reconstruct_execution_permission() {
    let (temp, store, saved, _, _) = setup(8192, 8000);
    let id = saved.trial_id().clone();
    let run_id = {
        let mut w = HistoryWorker::for_store(&store).unwrap();
        let started = prepare(&mut w, &saved, &JobControl::new(1, 0));
        started.run().id.clone()
    };
    drop(saved);
    drop(store);
    let (_, h) = hooked(Hooks::default(), || {
        let reopened = temp.open();
        let w = HistoryWorker::for_store(&reopened).unwrap();
        let saved = w.load_saved(&id).unwrap();
        let view = HistoryReader::new(&reopened)
            .read_analysis(saved.trial(), &run_id)
            .unwrap();
        assert_eq!(view.run.state, AnalysisRunState::Running);
        assert!(view.result.is_none());
        // Explicit interruption resolution is covered by W/J05a; read-only reopen must not mutate it.
        let again = w.load_saved(&id).unwrap();
        assert_eq!(again.target().expected, saved.target().expected);
    });
    assert_eq!(counts(&h), (0, 0, 0));
}

fn maximum_mp3() -> Vec<u8> {
    const MAX: usize = 6 * 1024 * 1024;
    let padding = MAX - 10 - 384 * 2500;
    let mut b = Vec::with_capacity(MAX);
    b.extend(b"ID3\x03\x00\x00");
    b.extend([
        ((padding >> 21) & 127) as u8,
        ((padding >> 14) & 127) as u8,
        ((padding >> 7) & 127) as u8,
        (padding & 127) as u8,
    ]);
    b.resize(10 + padding, 0);
    for _ in 0..2500 {
        b.extend([0xff, 0xfb, 0x94, 0]);
        b.resize(b.len() + 380, 0);
    }
    assert_eq!(b.len(), MAX);
    b
}
#[test]
fn lj01b_maximum_compressed_input_succeeds_with_ui_retained_under_64_mib() {
    let temp = Temp::new();
    let store = temp.open();
    let audio = qwen_audio::AudioInput::decode(maximum_mp3(), &CancellationToken::new())
        .expect("D qualified synthetic fixture");
    assert_eq!(
        (
            audio.info().sample_rate,
            audio.info().channels,
            audio.info().frames
        ),
        (48000, 2, 2880000)
    );
    let retained = audio.bytes().len() + audio.playback_wav().len();
    let saved = save_audio(&store, audio.clone());
    let (_, h) = hooked(Hooks::default(), || {
        let mut w = HistoryWorker::for_store(&store).unwrap();
        let c = JobControl::new(1, retained);
        let started = prepare(&mut w, &saved, &c);
        let completion = measure_local(started, None, &c);
        let report = completion.report().expect("legal maximum must succeed");
        assert_eq!(report.measures.duration_seconds, 60.0);
        persist_completion(&mut w, &completion);
        assert_eq!(audio.bytes().len(), 6 * 1024 * 1024); // Keep the actual UI allocation live through save.
    });
    let mut samples = 0;
    for e in h.events {
        if let LocalEvent::Buffers { phase, allocations } = e {
            samples += 1;
            let mut unique = BTreeMap::new();
            for (id, bytes) in allocations {
                if let Some(previous) = unique.insert(id, bytes) {
                    assert_eq!(previous, bytes);
                }
            }
            let actual = unique
                .values()
                .try_fold(0usize, |n, b| n.checked_add(*b))
                .unwrap();
            assert!(actual >= retained, "UI allocations missing at {phase}");
            assert!(actual <= CAP, "{phase}: {actual}");
        }
    }
    assert!(
        samples >= 4,
        "observe decode, PCM conversion, analysis and serialization overlap"
    );
}

#[test]
fn lj03_excess_retained_memory_rejects_before_analysis_and_preserves_input() {
    let (_t, store, saved, original, _) = setup(8192, 8000);
    let (_, h) = hooked(Hooks::default(), || {
        let mut w = HistoryWorker::for_store(&store).unwrap();
        assert!(w
            .prepare_local(&saved, &JobControl::new(1, CAP + 1))
            .is_err());
        assert_preserved(&store, &saved, &original);
    });
    assert_eq!(counts(&h).1, 0);
    assert_eq!(counts(&h).2, 0);
}

#[test]
fn lj01b_asset_maximum_read_has_exact_capacity_and_preserves_error_classes() {
    use crate::assets::{AssetKind, AssetStore, MAX_ASSET_BYTES};
    let temp = Temp::new();
    let assets = AssetStore::new(temp.0.clone());
    let original = vec![0x5a; MAX_ASSET_BYTES];
    let reference = assets.put(AssetKind::FileBlob, &original).unwrap();
    let read = assets.read(&reference).unwrap();
    assert_eq!(read, original);
    assert_eq!(
        read.capacity(),
        MAX_ASSET_BYTES,
        "bounded read must not geometrically overallocate"
    );
    drop(read);
    let path = temp.0.join("assets").join(reference.filename());
    for length in [MAX_ASSET_BYTES - 1, MAX_ASSET_BYTES + 1] {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(length as u64)
            .unwrap();
        assert_eq!(
            assets.read(&reference).unwrap_err(),
            "媒体のサイズが一致しません。"
        );
        assert_eq!(std::fs::metadata(&path).unwrap().len(), length as u64);
    }
    std::fs::write(&path, &original).unwrap();
    let mut damaged = original;
    damaged[0] ^= 1;
    std::fs::write(&path, &damaged).unwrap();
    assert_eq!(
        assets.read(&reference).unwrap_err(),
        "媒体の破損を検出しました。原本を上書きしません。"
    );
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
}

#[cfg(windows)]
#[test]
fn lj01b_streaming_hash_matches_known_vector_and_one_shot_across_chunk_boundaries() {
    use crate::assets::{sha256, sha256_stream};
    use std::io::{Cursor, Read};
    struct ShortReads(Cursor<Vec<u8>>);
    impl Read for ShortReads {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = out.len().min(137);
            self.0.read(&mut out[..n])
        }
    }
    assert_eq!(
        sha256_stream(&mut Cursor::new(b"abc"), || true).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    for size in [0, 1, 65535, 65536, 65537, 6 * 1024 * 1024] {
        let bytes: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
        let expected = sha256(&bytes).unwrap();
        assert_eq!(
            sha256_stream(&mut ShortReads(Cursor::new(bytes)), || true).unwrap(),
            expected
        );
    }
}

#[cfg(windows)]
#[test]
fn lj01b_streaming_hash_cancellation_and_read_failure_return_no_digest() {
    use crate::assets::sha256_stream;
    use std::io::Read;
    struct Source {
        reads: usize,
        fail: bool,
    }
    impl Read for Source {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.reads += 1;
            assert!(
                self.reads <= 3,
                "bounded fixture: ignored cancellation must fail rather than hang"
            );
            if self.fail {
                return Err(std::io::Error::other("synthetic read failure"));
            }
            assert!(out.len() <= 65536, "streaming scratch must stay bounded");
            out.fill(7);
            Ok(out.len())
        }
    }
    let mut cancelled = Source {
        reads: 0,
        fail: false,
    };
    assert!(sha256_stream(&mut cancelled, || false).is_err());
    assert_eq!(cancelled.reads, 0);
    let mut failing = Source {
        reads: 0,
        fail: true,
    };
    assert!(sha256_stream(&mut failing, || true).is_err());
    assert_eq!(failing.reads, 1);
    let mut partial = Source {
        reads: 0,
        fail: false,
    };
    let mut checks = 0;
    assert!(sha256_stream(&mut partial, || {
        checks += 1;
        checks == 1
    })
    .is_err());
    assert!(partial.reads <= 1, "cancellation must not keep reading");
}

#[cfg(windows)]
#[test]
#[ignore = "Dedicated local Praat gate: explicitly set WW_TEST_PRAAT_EXE and run --ignored; no search/download"]
fn lj03_real_praat_synthetic_tone_roundtrips_engine_identity() {
    let exe = std::env::var_os("WW_TEST_PRAAT_EXE")
        .map(PathBuf::from)
        .expect("dedicated fixture not supplied");
    assert!(exe.is_absolute());
    assert!(exe.is_file());
    let temp = Temp::new();
    let store = temp.open();
    let (mut bytes, _) = wav(0, 8000);
    for (i, chunk) in bytes[56..].chunks_exact_mut(2).enumerate() {
        let sample = (12000.0 * (2.0 * std::f64::consts::PI * 200.0 * i as f64 / 8000.0).sin())
            .round() as i16;
        chunk.copy_from_slice(&sample.to_le_bytes());
    }
    let saved = save_audio(&store, qwen_audio::AudioInput::parse(bytes).unwrap());
    let (_, h) = hooked(Hooks::default(), || {
        let mut w = HistoryWorker::for_store(&store).unwrap();
        let c = JobControl::new(1, 0);
        let completion = measure_local(prepare(&mut w, &saved, &c), Some(exe), &c);
        assert!(completion.stopped());
        assert!(!completion.cleanup_warning());
        let result = completion
            .report()
            .expect("pinned real engine must produce report");
        let engine = result
            .pitch_engine
            .as_ref()
            .expect("actual engine identity required");
        assert!(engine.binary_sha256.is_some());
        assert!(engine.script_sha256.is_some());
        assert!(!engine.version.is_empty());
        match result.measures.pitch.median_hz {
            SampleValue::Finite(hz) => assert!((hz - 200.0).abs() < 5.0),
            _ => panic!("voiced tone"),
        }
        let terminal = persist_completion(&mut w, &completion);
        let actual = HistoryReader::new(&store)
            .read_analysis(terminal.trial(), &completion.run().id)
            .unwrap();
        assert_eq!(actual.result.as_ref(), completion.report());
    });
    assert_eq!(counts(&h), (1, 1, 1));
}

#[test]
fn lj03_running_committed_but_unverified_cannot_start_engine() {
    let (_t, store, saved, original, _) = setup(8192, 8000);
    let (_, h) = hooked(
        Hooks {
            fail_worker: Some(jobs_tests::WorkerPoint::BeforeReadback),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            assert!(w.prepare_local(&saved, &JobControl::new(1, 0)).is_err());
            let current = w.load_saved(saved.trial_id()).unwrap();
            assert_eq!(current.trial().analysis.len(), 1);
            let id = current.trial().analysis.keys().next().unwrap();
            let actual = HistoryReader::new(&store)
                .read_analysis(current.trial(), id)
                .unwrap();
            assert_eq!(actual.run.state, AnalysisRunState::Running);
            assert!(actual.result.is_none());
            assert_preserved(&store, &saved, &original);
        },
    );
    assert!(h
        .seen_worker
        .contains(&jobs_tests::WorkerPoint::BeforeReadback));
    assert_eq!(counts(&h), (1, 0, 0));
}

#[test]
fn lj01b_three_gp_copy_rechecks_actual_empty_file_and_work_boundary() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tools/qwen-audio/tests/fixtures/formats/tone.3gp"
    ));
    for extra in [0u64, 1] {
        let temp = Temp::new();
        let store = temp.open();
        let audio = qwen_audio::AudioInput::decode(source.to_vec(), &CancellationToken::new())
            .expect("qualified 3GP fixture");
        let saved = save_audio(&store, audio);
        let work = temp.0.join("host/audio-history/work");
        std::fs::create_dir_all(&work).unwrap();
        let sentinel = work.join("unrelated.keep");
        std::fs::write(&sentinel, b"").unwrap();
        let path = sentinel.clone();
        let root = work.clone();
        let (_, h) = hooked(
            Hooks {
                on_event: Some(Box::new(move |e| {
                    if let LocalEvent::BeforeCopy { bytes } = e {
                        assert_eq!(*bytes, source.len() as u64);
                        let inputs: Vec<_> = std::fs::read_dir(&root)
                            .unwrap()
                            .filter_map(|entry| {
                                let p = entry.unwrap().path().join("input.3gp");
                                p.is_file().then_some(p)
                            })
                            .collect();
                        assert_eq!(
                            inputs.len(),
                            1,
                            "D must have created one observable empty file"
                        );
                        assert_eq!(
                            std::fs::metadata(&inputs[0]).unwrap().len(),
                            0,
                            "permission precedes payload write"
                        );
                        std::fs::OpenOptions::new()
                            .write(true)
                            .open(&path)
                            .unwrap()
                            .set_len(CAP as u64 - *bytes + extra)
                            .unwrap();
                    }
                })),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let c = JobControl::new(1, 0);
                let prepared = w.prepare_local(&saved, &c);
                if extra == 0 {
                    let started = match prepared {
                        Ok(s) => s,
                        Err(_) => panic!("work bound equality must succeed"),
                    };
                    let completion = measure_local(started, None, &c);
                    assert!(completion.report().is_some());
                    persist_completion(&mut w, &completion);
                } else {
                    let failure = match prepared {
                        Err(e) => e,
                        Ok(_) => panic!("one byte excess must refuse copy"),
                    };
                    assert!(failure.stopped());
                    assert!(failure.running().is_none());
                    assert!(w
                        .load_saved(saved.trial_id())
                        .unwrap()
                        .trial()
                        .analysis
                        .is_empty());
                }
                assert_eq!(
                    std::fs::metadata(&sentinel).unwrap().len(),
                    CAP as u64 - source.len() as u64 + extra
                );
                assert_eq!(
                    std::fs::read_dir(&work).unwrap().count(),
                    1,
                    "own stopped copy cleaned; sentinel preserved"
                );
                assert_eq!(
                    HistoryReader::new(&store)
                        .read_original(&saved.trial().input.audio.original)
                        .unwrap(),
                    source
                );
            },
        );
        assert_eq!(
            h.events
                .iter()
                .filter(|e| matches!(e, LocalEvent::BeforeCopy { .. }))
                .count(),
            1
        );
        if extra == 1 {
            assert_eq!(counts(&h).1, 0);
            assert_eq!(counts(&h).2, 0);
        }
    }
}

#[test]
fn lj03_clock_reversal_never_fabricates_end_time_or_retimes_a_computed_result() {
    let (_t, store, saved, original, _) = setup(8192, 8000);
    let start = RecordedAt {
        utc_millis: 1_700_000_000_000,
        offset_minutes: 540,
    };
    let backwards = RecordedAt {
        utc_millis: start.utc_millis - 1,
        ..start
    };
    let later = RecordedAt {
        utc_millis: start.utc_millis + 1000,
        ..start
    };
    let (_, h) = hooked(
        Hooks {
            now: Some(start),
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let c = JobControl::new(1, 0);
            let started = prepare(&mut w, &saved, &c);
            let running = started.run().clone();
            assert_eq!(running.started_at, start);
            HOOKS.with(|s| s.borrow_mut().as_mut().unwrap().now = Some(backwards));
            let completion = measure_local(started, None, &c);
            let json = serde_json::to_vec(
                completion
                    .report()
                    .expect("clock failure must retain computed measures"),
            )
            .unwrap();
            assert_eq!(completion.run().id, running.id);
            assert!(
                completion.run().ended_at.is_none_or(|t| t == backwards),
                "end time must not be fabricated"
            );
            assert!(w.terminal_attempt(&completion).is_err());
            HOOKS.with(|s| s.borrow_mut().as_mut().unwrap().now = Some(later));
            assert!(
                w.terminal_attempt(&completion).is_err(),
                "later wall clock cannot rewrite actual measurement end"
            );
            assert_eq!(
                serde_json::to_vec(completion.report().unwrap()).unwrap(),
                json
            );
            let latest = w.load_saved(saved.trial_id()).unwrap();
            let actual = HistoryReader::new(&store)
                .read_analysis(latest.trial(), &running.id)
                .unwrap();
            assert_eq!(actual.run, running);
            assert!(actual.result.is_none());
            assert_preserved(&store, &saved, &original);
        },
    );
    assert_eq!(counts(&h), (1, 1, 1));
    assert_eq!(h.extracts.load(Ordering::SeqCst), 1);
}

#[test]
fn lj03_foreign_control_cannot_consume_running_execution_or_publish_results() {
    // Equal generation is insufficient: a different token/commit flag belongs to a different control.
    for wrong_generation in [7, 8] {
        let (_t, store, saved, original, _) = setup(8192, 8000);
        let (_, h) = hooked(
            Hooks {
                backend: Some(Backend::Voiced),
                ..Default::default()
            },
            || {
                let mut w = HistoryWorker::for_store(&store).unwrap();
                let control = JobControl::new(7, 0);
                let started = prepare(&mut w, &saved, &control);
                let running = started.run().clone();
                let foreign = JobControl::new(wrong_generation, 0);
                let rejected = measure_local(started, None, &foreign);
                assert!(rejected.report().is_none());
                assert!(w.terminal_attempt(&rejected).is_err());
                let latest = w.load_saved(saved.trial_id()).unwrap();
                let actual = HistoryReader::new(&store)
                    .read_analysis(latest.trial(), &running.id)
                    .unwrap();
                assert_eq!(actual.run, running);
                assert!(actual.result.is_none());
                assert_preserved(&store, &saved, &original);
            },
        );
        assert_eq!(counts(&h), (1, 0, 0));
        assert_eq!(h.extracts.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn lj04_terminal_assembly_failure_retains_same_completion_without_remeasurement() {
    let (temp, store, saved, original, _) = setup(8192, 8000);
    let (_, h) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let c = JobControl::new(1, 0);
            let started = prepare(&mut w, &saved, &c);
            let running = started.run().clone();
            let completion = measure_local(started, None, &c);
            let completed_run = completion.run().clone();
            let json = serde_json::to_vec(completion.report().unwrap()).unwrap();
            let marker = temp.0.join("host/pending-material-commit.json");
            std::fs::write(
                &marker,
                b"synthetic pending marker: never recover or overwrite",
            )
            .unwrap();
            assert!(
                w.terminal_attempt(&completion).is_err(),
                "assembly must reject real pending storage operation"
            );
            assert_eq!(
                std::fs::read(&marker).unwrap(),
                b"synthetic pending marker: never recover or overwrite"
            );
            assert_eq!(completion.run(), &completed_run);
            assert_eq!(
                serde_json::to_vec(completion.report().unwrap()).unwrap(),
                json
            );
            std::fs::remove_file(&marker).unwrap(); // Only this fixture's sentinel, never an application pending operation.
            let before_retry = w.load_saved(saved.trial_id()).unwrap();
            assert_eq!(
                HistoryReader::new(&store)
                    .read_analysis(before_retry.trial(), &running.id)
                    .unwrap()
                    .run,
                running
            );
            let attempt = w.terminal_attempt(&completion).unwrap();
            let terminal = committed(w.persist(&attempt, &AtomicBool::new(false)));
            let result = HistoryReader::new(&store)
                .read_analysis(terminal.trial(), &running.id)
                .unwrap();
            assert_eq!(result.run, completed_run);
            assert_eq!(serde_json::to_vec(&result.result.unwrap()).unwrap(), json);
            assert_eq!(terminal.trial().analysis.len(), 1);
            assert_preserved(&store, &saved, &original);
        },
    );
    assert_eq!(counts(&h), (1, 1, 1));
    assert_eq!(h.extracts.load(Ordering::SeqCst), 1);
}

// Completion adoption and persistence regressions.
use std::collections::BTreeSet;

#[test]
fn lr2_cancel_after_success_rejects_old_report_and_saves_separate_cancelled_terminal() {
    let (_temp, store, saved, original, _) = setup(8192, 8000);
    let (_, h) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let control = JobControl::new(71, 0);
            let started = prepare(&mut w, &saved, &control);
            let running = started.run().clone();
            let completion = measure_local(started, None, &control);
            assert_eq!(completion.run().state, AnalysisRunState::Complete);
            assert!(
                completion.report().is_some(),
                "fixture reached successful measurement"
            );
            assert!(completion.stopped());
            control.cancel();
            assert!(control.save_flag().load(Ordering::Acquire));
            assert!(
                w.terminal_attempt(&completion).is_err(),
                "cancelled generation cannot publish its prior success"
            );
            let latest = w.load_saved(saved.trial_id()).unwrap();
            let durable = HistoryReader::new(&store)
                .read_analysis(latest.trial(), &running.id)
                .unwrap();
            assert_eq!(durable.run, running);
            assert!(durable.result.is_none());

            // A distinct, explicit cancellation authority is needed to save the terminal.
            let cancelled = completion
                .cancelled(&control)
                .expect("same cancelled control with confirmed stop");
            assert_eq!(cancelled.run().id, running.id);
            assert_eq!(cancelled.run().trial, running.trial);
            assert_eq!(cancelled.run().audio, running.audio);
            assert_eq!(cancelled.run().pcm, running.pcm);
            assert_eq!(cancelled.run().profile, running.profile);
            assert_eq!(cancelled.run().started_at, running.started_at);
            assert_eq!(cancelled.run().state, AnalysisRunState::Cancelled);
            assert!(cancelled.report().is_none());
            assert!(cancelled.run().result.is_none());
            let attempt = w.terminal_attempt(&cancelled).unwrap();
            let save_flag = AtomicBool::new(false);
            assert!(!save_flag.load(Ordering::Acquire));
            let terminal = committed(w.persist(&attempt, &save_flag));
            let actual = HistoryReader::new(&store)
                .read_analysis(terminal.trial(), &running.id)
                .unwrap();
            assert_eq!(actual.run.state, AnalysisRunState::Cancelled);
            assert!(actual.result.is_none() && actual.run.result.is_none());
            assert_eq!(
                actual.run.failure.as_ref().unwrap().domain,
                FailureDomain::Analysis
            );
            assert_eq!(actual.run.failure.as_ref().unwrap().code, "cancelled");
            assert_eq!(terminal.trial().analysis.len(), 1);
            assert_preserved(&store, &saved, &original);
        },
    );
    assert_eq!(counts(&h), (1, 1, 1));
    assert_eq!(h.extracts.load(Ordering::SeqCst), 1);
}

fn lr2_recovery_bytes(root: &std::path::Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let directory = root.join("host/audio-history/recovery");
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            assert!(path.is_file(), "fixture recovery entry is a file");
            (
                path.file_name().unwrap().into(),
                std::fs::read(path).unwrap(),
            )
        })
        .collect()
}

#[test]
fn lr2_restart_with_published_result_rejects_new_prepare_until_explicit_recovery() {
    let (temp, store, saved, original, _) = setup(8192, 8000);
    let trial_id = saved.trial_id().clone();
    let ((running, operation, expected_json, head), measured) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let control = JobControl::new(81, 0);
            let started = prepare(&mut w, &saved, &control);
            let running = started.run().clone();
            let completion = measure_local(started, None, &control);
            let json = serde_json::to_vec(completion.report().unwrap()).unwrap();
            let attempt = w.terminal_attempt(&completion).unwrap();
            let head = ProgressHistoryHead.read_current(&store).unwrap();
            HOOKS.with(|s| {
                s.borrow_mut().as_mut().unwrap().fail_progress =
                    Some(ProgressCheckpoint::BeforePointer)
            });
            let failed = w.persist(&attempt, &AtomicBool::new(false));
            assert!(!matches!(
                failed.outcome,
                PersistOutcome::Committed(_) | PersistOutcome::AlreadyTerminal(_)
            ));
            HOOKS.with(|s| {
                let mut s = s.borrow_mut();
                let h = s.as_mut().unwrap();
                assert!(
                    h.seen_progress.contains(&ProgressCheckpoint::BeforePointer),
                    "published result reached commit boundary"
                );
                h.fail_progress = None;
            });
            assert_eq!(ProgressHistoryHead.read_current(&store).unwrap(), head);
            let page = w.recover_page(None).unwrap();
            assert!(page.diagnostics.is_empty());
            let candidate = page
                .candidates
                .iter()
                .find(|c| &c.operation == attempt.operation())
                .unwrap();
            assert_eq!(candidate.state, RecoveryState::PublishedUncommitted);
            (running, attempt.operation().clone(), json, head)
        },
    );
    assert_eq!(counts(&measured), (1, 1, 1));
    // Drop every live result/attempt/control and reopen real Storage. No fixture payload is supplied to recovery.
    drop(saved);
    drop(store);
    let reopened = temp.open();
    let mut w = HistoryWorker::for_store(&reopened).unwrap();
    let current = w.load_saved(&trial_id).unwrap();
    let before_candidates = w.recover_page(None).unwrap();
    let before_intents = lr2_recovery_bytes(&temp.0);
    let (_, blocked) = hooked(Hooks::default(), || {
        assert!(
            w.prepare_local(&current, &JobControl::new(82, 0)).is_err(),
            "new analysis must not invalidate the old uncommitted result candidate"
        );
    });
    assert_eq!(
        counts(&blocked),
        (0, 0, 0),
        "reject before decoder or engine starts"
    );
    assert_eq!(ProgressHistoryHead.read_current(&reopened).unwrap(), head);
    assert_eq!(w.recover_page(None).unwrap(), before_candidates);
    assert_eq!(lr2_recovery_bytes(&temp.0), before_intents);
    let actual = HistoryReader::new(&reopened)
        .read_analysis(current.trial(), &running.id)
        .unwrap();
    assert_eq!(actual.run, running);
    assert!(actual.result.is_none());
    assert_preserved(&reopened, &current, &original);

    let (recovered, recovery_hooks) = hooked(Hooks::default(), || {
        let plan = w.inspect_interrupted(&trial_id, &running.id).unwrap();
        assert!(plan.candidates().iter().any(|c| c.operation == operation));
        let resolution = w
            .confirm_interrupted(
                plan,
                InterruptedChoice::Recover(operation.clone()),
                RecordedAt {
                    utc_millis: running.started_at.utc_millis + 1000,
                    offset_minutes: running.started_at.offset_minutes,
                },
            )
            .unwrap();
        committed(w.resolve_interrupted(
            &trial_id,
            &running.id,
            &resolution,
            &AtomicBool::new(false),
        ))
    });
    assert_eq!(counts(&recovery_hooks), (0, 0, 0));
    let recovered_view = HistoryReader::new(&reopened)
        .read_analysis(recovered.trial(), &running.id)
        .unwrap();
    assert_eq!(recovered_view.run.state, AnalysisRunState::Complete);
    assert_eq!(
        serde_json::to_vec(&recovered_view.result.unwrap()).unwrap(),
        expected_json
    );
    let (_, rerun_hooks) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            ..Default::default()
        },
        || {
            let control = JobControl::new(83, 0);
            let started = prepare(&mut w, &recovered, &control);
            assert_ne!(started.run().id, running.id);
            let completion = measure_local(started, None, &control);
            let terminal = persist_completion(&mut w, &completion);
            assert_eq!(terminal.trial().analysis.len(), 2);
            let old = HistoryReader::new(&reopened)
                .read_analysis(terminal.trial(), &running.id)
                .unwrap();
            assert_eq!(
                serde_json::to_vec(&old.result.unwrap()).unwrap(),
                expected_json
            );
            assert_preserved(&reopened, &current, &original);
        },
    );
    assert_eq!(counts(&rerun_hooks), (1, 1, 1));
}

#[test]
fn lr2_post_analysis_inventory_failure_retains_report_for_same_run_save_only_retry() {
    let (temp, store, saved, original, _) = setup(8192, 8000);
    let marker = temp.0.join("host/pending-material-commit.json");
    let inject_path = marker.clone();
    let (_, h) = hooked(
        Hooks {
            backend: Some(Backend::Voiced),
            on_event: Some(Box::new(move |event| {
                if matches!(event, LocalEvent::Analyze { .. }) {
                    std::fs::write(
                        &inject_path,
                        b"synthetic inventory guard; preserve until fixture removal",
                    )
                    .unwrap();
                }
            })),
            ..Default::default()
        },
        || {
            let mut w = HistoryWorker::for_store(&store).unwrap();
            let control = JobControl::new(91, 0);
            let started = prepare(&mut w, &saved, &control);
            let id = started.run().id.clone();
            let completion = measure_local(started, None, &control);
            assert_eq!(
                std::fs::read(&marker).unwrap(),
                b"synthetic inventory guard; preserve until fixture removal"
            );
            let report = completion.report().expect(
                "successful computation must survive transient post-analysis inventory failure",
            );
            assert_eq!(report.measures.duration_seconds, 1.0);
            assert_eq!(report.measures.pitch.median_hz, SampleValue::Finite(200.0));
            let json = serde_json::to_vec(report).unwrap();
            assert_eq!(completion.run().id, id);
            assert_eq!(
                completion
                    .storage_error()
                    .expect("separate storage error")
                    .kind,
                HistoryErrorKind::PendingMaterial
            );
            assert!(completion.stopped());
            assert!(
                w.terminal_attempt(&completion).is_err(),
                "pending storage operation must still block assembly"
            );
            std::fs::remove_file(&marker).unwrap(); // Only this isolated fixture marker.
            let attempt = w.terminal_attempt(&completion).unwrap();
            let terminal = committed(w.persist(&attempt, &AtomicBool::new(false)));
            let actual = HistoryReader::new(&store)
                .read_analysis(terminal.trial(), &id)
                .unwrap();
            assert_eq!(actual.run.state, AnalysisRunState::Complete);
            assert_eq!(serde_json::to_vec(&actual.result.unwrap()).unwrap(), json);
            assert_eq!(terminal.trial().analysis.len(), 1);
            assert_preserved(&store, &saved, &original);
        },
    );
    assert_eq!(counts(&h), (1, 1, 1));
    assert_eq!(h.extracts.load(Ordering::SeqCst), 1);
}

#[test]
fn lr2_maximum_input_observes_every_memory_phase_and_keeps_original_total_limits() {
    let temp = Temp::new();
    let store = temp.open();
    let audio = qwen_audio::AudioInput::decode(maximum_mp3(), &CancellationToken::new())
        .expect("qualified synthetic maximum MP3");
    assert_eq!(
        (
            audio.info().sample_rate,
            audio.info().channels,
            audio.info().frames
        ),
        (48000, 2, 2880000)
    );
    let retained = audio.bytes().len() + audio.playback_wav().len();
    let saved = save_audio(&store, audio.clone());
    let (_, h) = hooked(Hooks::default(), || {
        let mut w = HistoryWorker::for_store(&store).unwrap();
        let control = JobControl::new(101, retained);
        let started = prepare(&mut w, &saved, &control);
        let completion = measure_local(started, None, &control);
        assert_eq!(
            completion
                .report()
                .expect("legal maximum succeeds")
                .measures
                .duration_seconds,
            60.0
        );
        persist_completion(&mut w, &completion);
        assert_eq!(audio.bytes().len(), 6 * 1024 * 1024); // Keep UI allocation live throughout save.
    });
    let mut phases = BTreeSet::new();
    let mut samples = 0;
    for event in h.events {
        if let LocalEvent::Buffers { phase, allocations } = event {
            samples += 1;
            phases.insert(phase);
            let mut unique = BTreeMap::new();
            for (id, bytes) in allocations {
                if let Some(previous) = unique.insert(id, bytes) {
                    assert_eq!(previous, bytes);
                }
            }
            let actual = unique
                .values()
                .try_fold(0usize, |n, b| n.checked_add(*b))
                .unwrap();
            assert!(actual >= retained, "UI allocation missing at {phase}");
            assert!(actual <= CAP, "{phase}: {actual}");
        }
    }
    assert!(samples >= 4); // Preserve the original aggregate acceptance as well.
    for phase in ["read", "decode", "convert", "analyze", "json"] {
        assert!(
            phases.contains(phase),
            "missing real capacity observation at {phase}; observed {phases:?}"
        );
    }
}
