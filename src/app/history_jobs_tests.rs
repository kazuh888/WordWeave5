//! Host-side history ownership, cancellation and writer exclusion tests.
use super::backup_ui::RestoreRuntimeDecision as Decision;
use super::history_jobs::test_support as h;
use super::*;
use std::{collections::BTreeMap, fs, path::Path, sync::mpsc, thread};

// Public only to sibling cfg(test) adapter. No production API additions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Probe {
    pub owner: u64,
    pub scope_matches: bool,
    pub registration_count: usize,
    pub epoch: u64,
    pub generation: u64,
    pub worker: bool,
    pub worker_finished: bool,
    pub writer_pending: bool,
    pub deferred_persist: bool,
    pub first_loss: Option<String>,
    pub cancel_requested: bool,
    pub exit_confirmation: bool,
    pub accepting: bool,
    pub normal_saves: usize, // successful ordinary progress commits, not attempts
    pub analyses: usize,     // actual analyze boundary; not computed from run count
    pub decodes: usize,
    pub posts: Option<usize>, // None until a real transport observer is connected
    pub retained: Option<Retained>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Retained {
    pub trial: String,
    pub run: String,
    pub operation: String,
    pub report: Vec<u8>,
    pub request: Vec<u8>,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Phase {
    AdvicePrepare,
    AdviceBegin,
    SendingVerified,
    WriterHeld,
    CompletionSent,
    RunningBeforeCommit,
    RunningAfterCommit,
    TerminalBeforeCommit,
    TerminalAfterCommit,
}
pub(super) struct Gate {
    pub phase: Phase,
    pub entered: mpsc::Sender<()>,
    pub release: mpsc::Receiver<()>,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Fault {
    None,
    SpawnOnce,
    DispatchSpawnOnce,
    TerminalSaveOnce,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum ExitChoice {
    Cancel,
    RetrySave,
    Discard,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Corruption {
    Unregistered,
    ForeignScope,
    ForeignOwner,
    EpochOverflow,
    DecoderStopUnknown,
    PraatWaitUnknown,
    Trial,
    Run,
    OriginalHash,
    ReferenceHash,
    PcmHash,
    Generation,
    Inactive,
}

// Adapter signatures required in history_jobs::test_support:
// probe(&WordApp) -> Probe                      // pure read
// install(&mut WordApp, Option<Gate>, Fault)    // instance-local fault/gate only
// cancel(&mut WordApp)
// retry(&mut WordApp) -> Result<(), String>     // real save-only retry
// hide(&mut WordApp)                           // actual hide action, not Drop
// choose_exit(&mut WordApp, ExitChoice)         // actual confirmation action
// corrupt(&mut WordApp, Corruption)            // negative fixture ONLY
// shutdown_and_join(&mut WordApp)              // cleanup; no writes/new jobs
// poll, ordinary writes, viewport close, P1/P2 handlers are called directly.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct DiskTrial {
    pub trial: String,
    pub original: Vec<u8>,
    pub reference: String,
    pub runs: Vec<DiskRun>,
}
impl std::fmt::Debug for DiskTrial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiskTrial")
            .field("trial", &self.trial)
            .field("original_bytes", &self.original.len())
            .field("reference", &self.reference)
            .field("runs", &self.runs)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DiskRun {
    pub run: String,
    pub terminal: bool,
    pub report: Option<Vec<u8>>,
}
fn start_synthetic(
    app: &mut WordApp,
    bytes: Vec<u8>,
    reference: &str,
    gate: Option<Gate>,
    fault: Fault,
) -> Result<(), String> {
    use wordweave5::audio_history::jobs::{DraftMetadata, SaveDraft};
    use wordweave5::audio_history::{CaptureProfile, Origin, PracticeClaim, Sha256, SourceTag};
    let version = Sha256::parse(&"a".repeat(64)).unwrap();
    let mut capture = CaptureProfile {
        device: None,
        distance: None,
        gain: None,
        environment: None,
        confirmed_at: None,
        version: version.clone(),
    };
    capture.version = wordweave5::audio_history::hash_capture(&capture).unwrap();
    let draft = SaveDraft::new(
        qwen_audio::AudioInput::parse(bytes).unwrap(),
        DraftMetadata {
            source: SourceTag {
                host: "wordweave5".into(),
                id: "synthetic-history-h".into(),
                version: version.as_str().into(),
            },
            reference: reference.into(),
            origin: Origin::CapturedWav,
            warnings: vec![],
            capture,
            claim: PracticeClaim::Reference,
        },
    )
    .unwrap();
    h::install(app, gate, fault);
    app.start_save(draft, true)
}
fn read_trials(app: &WordApp) -> Vec<DiskTrial> {
    use wordweave5::audio_history::{AnalysisRunState, HistoryReader};
    let storage = app.storage.as_ref().unwrap();
    let progress = storage.read_progress().unwrap();
    let reader = HistoryReader::new(storage);
    let mut after = None;
    let mut out = Vec::new();
    loop {
        let view = reader.read_page(progress.audio_history.as_ref(), after.as_ref());
        assert!(view.diagnostics.is_empty(), "history readback diagnostics");
        for trial in view.trials {
            assert!(trial.diagnostics.is_empty() && trial.original_available);
            let doc = trial.document;
            let runs = doc
                .analysis
                .keys()
                .map(|id| {
                    let analysis = reader.read_analysis(&doc, id).unwrap();
                    DiskRun {
                        run: id.as_str().into(),
                        terminal: analysis.run.state != AnalysisRunState::Running,
                        report: analysis
                            .run
                            .result
                            .as_ref()
                            .map(|blob| reader.read_original(blob).unwrap()),
                    }
                })
                .collect();
            out.push(DiskTrial {
                trial: doc.id.as_str().into(),
                original: reader.read_original(&doc.input.audio.original).unwrap(),
                reference: doc.input.reference.text.clone(),
                runs,
            });
        }
        match view.next_after {
            Some(next) => {
                assert_ne!(after.as_ref(), Some(&next));
                after = Some(next);
            }
            None => break,
        }
    }
    out
}
fn assert_no_observed_post(app: &WordApp) {
    // None is an explicitly unmeasured boundary, NOT evidence of zero POSTs.
    if let Some(count) = h::probe(app).posts {
        assert_eq!(count, 0);
    }
}

// Test-only access to the process-wide resource used by these new host fixtures.
// U tests must share this lease, not introduce another mutex or change the harness.
static HOST_FIXTURE_ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());
static HOST_FIXTURE_CLEANUP_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
thread_local! {
    static HOST_FIXTURE_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub(super) struct HostFixtureLease {
    _guard: std::sync::MutexGuard<'static, ()>,
    clean: bool,
}
impl HostFixtureLease {
    pub(super) fn acquire() -> Self {
        assert!(
            !HOST_FIXTURE_HELD.with(std::cell::Cell::get),
            "nested host fixture lease: finish the first fixture before constructing another"
        );
        // This mutex protects no product state. A test assertion may poison it
        // even though cleanup succeeded; product Progress gate poison is untouched.
        let guard = HOST_FIXTURE_ACCESS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert!(
            !HOST_FIXTURE_CLEANUP_FAILED.load(std::sync::atomic::Ordering::Acquire),
            "previous host fixture cleanup was not confirmed; shared test resource unavailable"
        );
        HOST_FIXTURE_HELD.with(|held| held.set(true));
        Self {
            _guard: guard,
            clean: false,
        }
    }
    /// Call only after every worker, app owner and temporary file is cleaned up.
    pub(super) fn mark_clean(&mut self) {
        self.clean = true;
    }
}
impl Drop for HostFixtureLease {
    fn drop(&mut self) {
        if !self.clean {
            HOST_FIXTURE_CLEANUP_FAILED.store(true, std::sync::atomic::Ordering::Release);
        }
        HOST_FIXTURE_HELD.with(|held| held.set(false));
    }
}
// Option permits safe, explicit app destruction before deleting the temp tree.
struct OwnedTestApp(Option<WordApp>);
impl std::ops::Deref for OwnedTestApp {
    type Target = WordApp;
    fn deref(&self) -> &WordApp {
        self.0.as_ref().expect("fixture app already dropped")
    }
}
impl std::ops::DerefMut for OwnedTestApp {
    fn deref_mut(&mut self) -> &mut WordApp {
        self.0.as_mut().expect("fixture app already dropped")
    }
}
fn wait_for_progress(deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    thread::park_timeout(remaining.min(Duration::from_millis(1)));
}
fn wait_for_gate(receiver: &mpsc::Receiver<()>, deadline: Instant) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(remaining.min(Duration::from_millis(1))) {
        Ok(()) => true,
        Err(mpsc::RecvTimeoutError::Timeout) => false,
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("FIXTURE: gate sender disappeared"),
    }
}

struct Fixture {
    ctx: egui::Context,
    app: OwnedTestApp,
    root: PathBuf,
    // Last field: its access token outlives all fixture owners during unwinding.
    lease: HostFixtureLease,
}
impl Fixture {
    fn new() -> Self {
        let lease = HostFixtureLease::acquire();
        let (ctx, app, root) = harness_tests::fixture();
        assert!(root.is_absolute() && root.starts_with(std::env::temp_dir()));
        assert_eq!(app.storage.as_ref().unwrap().dir, root.join("data"));
        Self {
            ctx,
            app: OwnedTestApp(Some(app)),
            root,
            lease,
        }
    }
    fn frame(&mut self) {
        harness_tests::frame(&self.ctx, &mut self.app, false);
    }
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.frame();
            if !h::probe(&self.app).worker {
                break;
            }
            assert!(Instant::now() < deadline, "worker did not settle");
            wait_for_progress(deadline);
        }
    }
    fn disk(&self) -> serde_json::Value {
        serde_json::to_value(self.app.storage.as_ref().unwrap().read_progress().unwrap()).unwrap()
    }
    fn progress(&self) -> serde_json::Value {
        serde_json::to_value(&self.app.progress).unwrap()
    }
    fn start(&mut self, gate: Option<Gate>, fault: Fault) {
        start_synthetic(&mut self.app, wav(), "合成参照A", gate, fault).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let already_panicking = thread::panicking();
        let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h::shutdown_and_join(&mut self.app);
            drop(self.app.0.take());
            fs::remove_dir_all(&self.root)
        }));
        match cleanup {
            Ok(Ok(())) => self.lease.mark_clean(),
            Ok(Err(error)) if already_panicking => {
                eprintln!("host fixture cleanup failed: {error}")
            }
            Ok(Err(error)) => panic!("host fixture cleanup failed: {error}"),
            Err(_) if already_panicking => {
                eprintln!("host fixture cleanup panicked; access remains unavailable")
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}
fn wav() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut w = hound::WavWriter::new(
        std::io::Cursor::new(&mut bytes),
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for n in 0..16_000 {
        w.write_sample(if n % 80 < 40 { 1000_i16 } else { -1000 })
            .unwrap();
    }
    w.finalize().unwrap();
    bytes
}
fn ready(app: &WordApp) {
    assert!(matches!(
        app.observe_restore_runtime().decision(),
        Decision::Ready
    ));
}
#[track_caller]
fn blocked(app: &WordApp) {
    let decision = app.observe_restore_runtime().decision();
    assert!(
        matches!(decision, Decision::Blocked),
        "expected Blocked, observed {}",
        match decision {
            Decision::Ready => "Ready",
            Decision::Blocked => "Blocked",
            Decision::Unknown => "Unknown",
        }
    );
}
fn unknown(app: &WordApp) {
    assert!(matches!(
        app.observe_restore_runtime().decision(),
        Decision::Unknown
    ));
}
fn reject(result: Result<(), String>) {
    let error = result.expect_err("manual operation must reject writer contention");
    assert!(
        error.contains("履歴") && error.contains("保存"),
        "wrong rejection: {error}"
    );
}

// Returns even for the old blocking UI route: watchdog always releases worker.
// Gate must be attached to the real worker AFTER acquiring progress exclusion.
fn while_held<T>(f: &mut Fixture, phase: Phase, action: impl FnOnce(&mut Fixture) -> T) -> T {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    f.start(
        Some(Gate {
            phase,
            entered: entered_tx,
            release: release_rx,
        }),
        Fault::None,
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match entered_rx.try_recv() {
            Ok(()) => break,
            Err(mpsc::TryRecvError::Disconnected) => panic!("FIXTURE: gate sender disappeared"),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        // Real join boundaries may start prepare/measure after saving input.
        f.app.poll_history_jobs();
        assert!(
            Instant::now() < deadline,
            "FIXTURE: real worker never reached gate"
        );
        if wait_for_gate(&entered_rx, deadline) {
            break;
        }
    }
    let (done_tx, done_rx) = mpsc::channel();
    let watchdog = thread::spawn(move || {
        let returned_before_release = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
        let _ = release_tx.send(());
        returned_before_release
    });
    let value = action(f);
    let _ = done_tx.send(());
    assert!(
        watchdog.join().unwrap(),
        "BEHAVIOR RED: UI blocked until writer was released"
    );
    value
}
#[derive(PartialEq, Eq)]
struct DiskFiles(BTreeMap<PathBuf, Vec<u8>>);
impl std::fmt::Debug for DiskFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|(p, b)| (p, b.len())))
            .finish()
    }
}
fn files(root: &Path) -> DiskFiles {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        use std::os::windows::fs::MetadataExt;
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            assert_eq!(meta.file_attributes() & 0x400, 0, "fixture reparse point");
            if meta.is_dir() {
                walk(base, &path, out);
            } else if path == base.join("app.lock") {
                assert_eq!(meta.len(), 0);
            } else {
                out.insert(
                    path.strip_prefix(base).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(root, root, &mut result);
    DiskFiles(result)
}

#[test]
fn h01_constructor_registers_once_and_read_observation_is_pure() {
    let f = Fixture::new();
    let p = h::probe(&f.app);
    assert_eq!(p.registration_count, 1);
    assert!(p.scope_matches);
    assert!(!p.worker && !p.writer_pending && p.first_loss.is_none());
    ready(&f.app);
    let disk = files(&f.root.join("data"));
    for _ in 0..3 {
        ready(&f.app);
        assert_eq!(h::probe(&f.app), p);
    }
    assert_eq!(files(&f.root.join("data")), disk);
}
#[test]
fn h01_missing_owner_scope_overflow_and_stop_evidence_are_sticky_unknown() {
    for fault in [
        Corruption::Unregistered,
        Corruption::ForeignScope,
        Corruption::ForeignOwner,
        Corruption::EpochOverflow,
        Corruption::DecoderStopUnknown,
        Corruption::PraatWaitUnknown,
    ] {
        let mut f = Fixture::new();
        h::corrupt(&mut f.app, fault);
        unknown(&f.app);
        let first = h::probe(&f.app)
            .first_loss
            .expect("initial loss must be retained");
        for _ in 0..3 {
            f.frame();
            unknown(&f.app);
            assert_eq!(h::probe(&f.app).first_loss.as_deref(), Some(first.as_str()));
        }
        assert!(start_synthetic(&mut f.app, wav(), "拒否用", None, Fault::None).is_err());
        assert_no_observed_post(&f.app);
    }
}
#[test]
fn h02_notification_is_not_join_and_observation_does_not_collect() {
    let mut f = Fixture::new();
    while_held(&mut f, Phase::CompletionSent, |f| {
        let before = h::probe(&f.app);
        assert!(before.worker);
        blocked(&f.app);
        for _ in 0..3 {
            blocked(&f.app);
            assert_eq!(h::probe(&f.app), before);
        }
        assert!(start_synthetic(&mut f.app, wav(), "二重開始", None, Fault::None).is_err());
    });
    f.settle();
    ready(&f.app);
    assert!(!h::probe(&f.app).worker);
}
#[test]
fn h02_finished_but_uncollected_worker_is_blocked_and_read_only_until_poll() {
    let mut f = Fixture::new();
    while_held(&mut f, Phase::CompletionSent, |f| {
        blocked(&f.app);
    });
    // Release is sent, but do not run update_ui/poll: completion must remain unadopted.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h::probe(&f.app).worker_finished {
        assert!(
            Instant::now() < deadline,
            "FIXTURE: worker did not finish after release"
        );
        wait_for_progress(deadline);
    }
    let p = h::probe(&f.app);
    assert!(p.worker);
    let disk = files(&f.root.join("data"));
    let trials = read_trials(&f.app);
    assert_eq!(trials.len(), 1);
    assert_eq!(trials[0].runs.len(), 1);
    assert!(trials[0].runs[0].report.is_none());
    for _ in 0..3 {
        blocked(&f.app);
        assert_eq!(h::probe(&f.app), p);
    }
    assert_eq!(files(&f.root.join("data")), disk);
    f.settle();
    let adopted = h::probe(&f.app);
    assert!(!adopted.worker);
    assert_ne!(adopted.epoch, p.epoch);
    let saved = read_trials(&f.app);
    assert_eq!(saved[0].trial, trials[0].trial);
    assert_eq!(saved[0].runs[0].run, trials[0].runs[0].run);
    assert!(saved[0].runs[0].terminal && saved[0].runs[0].report.is_some());
    ready(&f.app);
}
#[test]
fn h03_hidden_dialog_completes_into_original_trial_without_post() {
    let mut f = Fixture::new();
    while_held(&mut f, Phase::CompletionSent, |f| {
        h::hide(&mut f.app);
        f.app.page = Page::Home;
        blocked(&f.app);
    });
    f.settle();
    let trials = read_trials(&f.app);
    assert_eq!(trials.len(), 1);
    assert!(trials[0].original == wav(), "saved original WAV differs");
    assert_eq!(trials[0].reference, "合成参照A");
    assert_eq!(trials[0].runs.len(), 1);
    assert!(trials[0].runs[0].terminal);
    assert_no_observed_post(&f.app);
    assert!(f.app.page == Page::Home);
}
#[test]
fn h04_each_adoption_condition_rejects_late_report() {
    for mismatch in [
        Corruption::Trial,
        Corruption::Run,
        Corruption::OriginalHash,
        Corruption::ReferenceHash,
        Corruption::PcmHash,
        Corruption::Generation,
        Corruption::Inactive,
    ] {
        let mut f = Fixture::new();
        let before = while_held(&mut f, Phase::CompletionSent, |f| {
            let saved = read_trials(&f.app);
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].runs.len(), 1);
            h::corrupt(&mut f.app, mismatch);
            saved
        });
        f.settle();
        let after = read_trials(&f.app);
        assert_eq!(
            after.len(),
            1,
            "stale completion lost or duplicated the trial"
        );
        assert_eq!(after[0].trial, before[0].trial);
        assert!(
            after[0].original == before[0].original,
            "original WAV changed"
        );
        assert_eq!(after[0].reference, before[0].reference);
        assert_eq!(after[0].runs.len(), 1);
        assert_eq!(after[0].runs[0].run, before[0].runs[0].run);
        assert!(
            after[0].runs.iter().all(|r| r.report.is_none()),
            "stale result adopted: {mismatch:?}"
        );
        assert_no_observed_post(&f.app);
    }
}
#[test]
fn h05_cancel_invalidates_generation_but_preserves_saved_original() {
    let mut f = Fixture::new();
    while_held(&mut f, Phase::CompletionSent, |f| {
        let p = h::probe(&f.app);
        h::cancel(&mut f.app);
        let q = h::probe(&f.app);
        assert!(q.cancel_requested);
        assert_ne!(p.generation, q.generation);
        assert!(q.worker);
        blocked(&f.app);
    });
    f.settle();
    let trials = read_trials(&f.app);
    assert_eq!(trials.len(), 1);
    assert!(trials[0].original == wav(), "saved original WAV differs");
    assert!(trials[0].runs.iter().all(|r| r.report.is_none()));
}
#[test]
fn h07_restore_reservation_blocks_real_start_and_keeps_storage_unchanged() {
    let mut f = Fixture::new();
    let backup = f.root.join("synthetic-backup.zip");
    f.app.export_backup_to(&backup).unwrap();
    f.app.prepare_restore_from(backup).unwrap();
    f.app.recheck_reserved_restore().unwrap();
    let before = files(&f.root.join("data"));
    assert!(start_synthetic(&mut f.app, wav(), "予約中", None, Fault::None).is_err());
    assert_eq!(files(&f.root.join("data")), before);
    assert!(!h::probe(&f.app).worker);
    assert_no_observed_post(&f.app);
    f.app.recheck_reserved_restore().unwrap();
}
#[test]
fn h07_actual_owner_change_invalidates_reservation_without_restore_writes() {
    let mut f = Fixture::new();
    let backup = f.root.join("synthetic-backup.zip");
    f.app.export_backup_to(&backup).unwrap();
    f.app.prepare_restore_from(backup).unwrap();
    let before = files(&f.root.join("data"));
    h::corrupt(&mut f.app, Corruption::ForeignOwner);
    assert!(f.app.recheck_reserved_restore().is_err());
    assert_eq!(files(&f.root.join("data")), before);
    assert_no_observed_post(&f.app);
}
#[test]
#[cfg(debug_assertions)]
fn h08_unsaved_report_survives_close_cancel_and_save_only_retry() {
    let mut f = Fixture::new();
    f.start(None, Fault::TerminalSaveOnce);
    f.settle();
    let before = h::probe(&f.app);
    let retained = before
        .retained
        .clone()
        .expect("real terminal save failure must retain report");
    assert!(!retained.report.is_empty());
    blocked(&f.app);
    h::hide(&mut f.app);
    let output = harness_tests::frame(&f.ctx, &mut f.app, true);
    assert!(output.viewport_output.values().any(|v| v
        .commands
        .iter()
        .any(|c| matches!(c, egui::ViewportCommand::CancelClose))));
    assert!(h::probe(&f.app).exit_confirmation);
    let pending = h::probe(&f.app);
    h::choose_exit(&mut f.app, ExitChoice::Cancel);
    let cancelled = h::probe(&f.app);
    assert_eq!(cancelled.generation, pending.generation);
    assert_eq!(cancelled.cancel_requested, pending.cancel_requested);
    assert_ne!(cancelled.epoch, pending.epoch);
    assert_eq!(cancelled.retained, Some(retained.clone()));
    h::retry(&mut f.app).unwrap();
    f.settle();
    let after = h::probe(&f.app);
    assert!(after.retained.is_none());
    assert_eq!(after.analyses, before.analyses);
    assert_eq!(after.decodes, before.decodes);
    assert_no_observed_post(&f.app);
    let trials = read_trials(&f.app);
    assert_eq!(trials.len(), 1);
    assert_eq!(trials[0].runs.len(), 1);
    assert_eq!(trials[0].runs[0].run, retained.run);
    assert_eq!(
        trials[0].runs[0].report.as_deref(),
        Some(retained.report.as_slice())
    );
}
#[test]
#[cfg(debug_assertions)]
fn h08_retry_spawn_failure_keeps_exact_terminal_request_for_second_rescue() {
    let mut f = Fixture::new();
    f.start(None, Fault::TerminalSaveOnce);
    f.settle();
    let p = h::probe(&f.app);
    let retained = p
        .retained
        .clone()
        .expect("FIXTURE: terminal failure must retain computed result");
    assert!(!retained.report.is_empty() && !retained.request.is_empty());
    let original = read_trials(&f.app);
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].runs.len(), 1);
    assert!(original[0].runs[0].report.is_none());
    h::hide(&mut f.app);
    h::install(&mut f.app, None, Fault::SpawnOnce);
    let _ = h::retry(&mut f.app); // Sync Err and queued failed-start completion are both valid.
    f.settle();
    let failed = h::probe(&f.app);
    assert_eq!(failed.retained, Some(retained.clone()));
    assert!(!failed.worker && !failed.writer_pending && failed.first_loss.is_none());
    assert_eq!(failed.analyses, p.analyses);
    assert_eq!(failed.decodes, p.decodes);
    assert_eq!(read_trials(&f.app), original);
    blocked(&f.app);
    h::retry(&mut f.app).unwrap();
    f.settle();
    let rescued = h::probe(&f.app);
    assert!(rescued.retained.is_none());
    assert_eq!(rescued.analyses, p.analyses);
    assert_eq!(rescued.decodes, p.decodes);
    let saved = read_trials(&f.app);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].trial, original[0].trial);
    assert!(
        saved[0].original == original[0].original,
        "rescued original WAV changed"
    );
    assert_eq!(saved[0].runs.len(), 1);
    assert_eq!(saved[0].runs[0].run, retained.run);
    assert_eq!(
        saved[0].runs[0].report.as_deref(),
        Some(retained.report.as_slice())
    );
}
#[test]
fn h09_discard_confirmation_cannot_accept_new_work_or_skip_live_worker() {
    let mut f = Fixture::new();
    while_held(&mut f, Phase::CompletionSent, |f| {
        harness_tests::frame(&f.ctx, &mut f.app, true);
        h::choose_exit(&mut f.app, ExitChoice::Discard);
        let p = h::probe(&f.app);
        assert!(!p.accepting && p.worker);
        blocked(&f.app);
        assert!(start_synthetic(&mut f.app, wav(), "終了中", None, Fault::None).is_err());
        let output = harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(!output.viewport_output.values().any(|v| v
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Close))));
    });
    f.settle();
}

#[test]
#[cfg(debug_assertions)]
fn p01_dirty_ticks_defer_once_and_flush_latest_root_once_after_join() {
    let mut f = Fixture::new();
    let ordinary = h::probe(&f.app).normal_saves;
    f.app.progress.chats[0].draft = "未保存の合成会話".into();
    f.app.dirty = true;
    f.app.last_save = Instant::now() - Duration::from_secs(21);
    let last_save = f.app.last_save;
    while_held(&mut f, Phase::WriterHeld, |f| {
        for _ in 0..3 {
            f.app.tick(&f.ctx);
        }
        let p = h::probe(&f.app);
        assert_eq!(p.normal_saves, ordinary);
        assert!(p.writer_pending && p.deferred_persist && f.app.dirty);
        assert_eq!(f.app.last_save, last_save);
        assert!(f.app.fatal.is_none());
        assert_ne!(f.disk()["chats"][0]["draft"], "未保存の合成会話");
    });
    f.settle();
    assert_eq!(h::probe(&f.app).normal_saves, ordinary + 1);
    assert_eq!(f.disk()["chats"][0]["draft"], "未保存の合成会話");
    assert!(f.app.progress.audio_history.is_some());
    assert_eq!(f.disk()["audio_history"], f.progress()["audio_history"]);
    assert!(!f.app.dirty);
    f.frame();
    assert_eq!(h::probe(&f.app).normal_saves, ordinary + 1);
}
#[test]
fn p03_spawn_failure_releases_occupancy_without_inventing_stop_loss() {
    let mut f = Fixture::new();
    let _ = start_synthetic(&mut f.app, wav(), "失敗fixture", None, Fault::SpawnOnce);
    f.settle();
    let p = h::probe(&f.app);
    assert!(!p.worker && !p.writer_pending);
    assert!(p.first_loss.is_none());
    assert_eq!(p.analyses, 0);
    assert_no_observed_post(&f.app);
    blocked(&f.app); // unsaved original is retained, not silently discarded
}
#[test]
#[cfg(debug_assertions)]
fn p04_export_and_restore_direct_calls_reject_before_creation_or_mutation() {
    let mut f = Fixture::new();
    let dest = f.root.join("must-not-exist.wwbackup");
    while_held(&mut f, Phase::WriterHeld, |f| {
        let before = f.progress();
        let error = f
            .app
            .export_backup_to(&dest)
            .expect_err("export during history write");
        assert!(error.contains("履歴"));
        assert!(!dest.exists());
        let candidate = f.app.progress.clone();
        reject(f.app.restore(candidate));
        reject(f.app.import_deck(Vec::new()));
        assert_eq!(f.progress(), before);
    });
    f.settle();
    assert!(!dest.exists());
}
fn configure_never_run_codex(f: &mut Fixture) -> Entry {
    // The existing host spawn failure seam rejects BEFORE invoking any closure.
    // The executable is inert, and must never be executed or inspected by a child.
    f.app.restore_runtime_evidence.test_fail_host_spawns(true);
    let exe = f.root.join("never-executed-codex.exe");
    fs::write(&exe, b"synthetic inert fixture").unwrap();
    f.app.progress.settings.codex_path = exe.to_string_lossy().into_owned();
    f.app.progress.settings.ai_daily_limit = 100;
    f.app.progress.ai_calls.clear();
    let entry = f
        .app
        .deck
        .first()
        .expect("FIXTURE: real constructor must load a synthetic-test target")
        .clone();
    f.app.progress.japanese_drafts.insert(
        entry.id.clone(),
        "この教材で伝えたい合成の日本語原稿。".into(),
    );
    f.app.dirty = true;
    assert!(
        f.app.pending.is_none()
            && f.app.recorder.is_none()
            && f.app.session.is_none()
            && f.app.fatal.is_none()
    );
    entry
}
#[test]
#[cfg(debug_assertions)]
fn p_material_japanese_button_entry_rejects_before_spawn_and_never_auto_sends() {
    // Positive control proves this config/input reaches the actual spawn boundary.
    // No successful thread spawn, credential access, or send is permitted.
    {
        let mut control = Fixture::new();
        let entry = configure_never_run_codex(&mut control);
        let before = control
            .app
            .restore_runtime_evidence
            .test_host_spawn_attempts();
        control.app.launch_content(2, Some(entry.clone()));
        assert_eq!(
            control
                .app
                .restore_runtime_evidence
                .test_host_spawn_attempts(),
            before + 1,
            "FIXTURE: configuration/input rejected before the fail-spawn boundary"
        );
        assert!(control.app.pending.is_none());
        assert_eq!(
            control.app.progress.ai_calls.get(&today()).copied(),
            Some(1)
        );
        assert_eq!(
            control.disk()["japanese_drafts"][&entry.id],
            "この教材で伝えたい合成の日本語原稿。"
        );
    }
    let mut f = Fixture::new();
    let entry = configure_never_run_codex(&mut f);
    let text = f.app.progress.japanese_drafts[&entry.id].clone();
    let attempts = f.app.restore_runtime_evidence.test_host_spawn_attempts();
    let quota = f.app.progress.ai_calls.clone();
    while_held(&mut f, Phase::WriterHeld, |f| {
        assert!(h::probe(&f.app).writer_pending);
        assert!(
            f.app.pending.is_none()
                && f.app.recorder.is_none()
                && f.app.session.is_none()
                && f.app.fatal.is_none()
        );
        let disk = files(&f.root.join("data"));
        // Production materials_ui button must call this same entry directly.
        f.app.launch_content(2, Some(entry.clone()));
        assert_eq!(
            f.app.restore_runtime_evidence.test_host_spawn_attempts(),
            attempts
        );
        assert_eq!(f.app.progress.ai_calls, quota);
        assert_eq!(f.app.progress.japanese_drafts[&entry.id], text);
        assert!(f.app.dirty && f.app.pending.is_none());
        assert_eq!(files(&f.root.join("data")), disk);
    });
    f.settle();
    for _ in 0..3 {
        f.frame();
    }
    assert_eq!(
        f.app.restore_runtime_evidence.test_host_spawn_attempts(),
        attempts
    );
    assert_eq!(f.app.progress.ai_calls, quota);
    assert_eq!(f.app.progress.japanese_drafts[&entry.id], text);
    assert!(f.app.pending.is_none());
    // Only the next explicit click may reach spawn; it too is stopped before execution.
    f.app.launch_content(2, Some(entry.clone()));
    assert_eq!(
        f.app.restore_runtime_evidence.test_host_spawn_attempts(),
        attempts + 1
    );
    assert_eq!(f.app.progress.ai_calls.get(&today()).copied(), Some(1));
    assert_eq!(f.disk()["japanese_drafts"][&entry.id], text);
    assert!(f.app.pending.is_none());
}
#[test]
#[cfg(debug_assertions)]
fn p_reserve_generation_directly_refuses_writer_without_quota_or_disk_changes() {
    let mut f = Fixture::new();
    configure_never_run_codex(&mut f);
    let before = f.app.progress.ai_calls.clone();
    while_held(&mut f, Phase::WriterHeld, |f| {
        let disk = files(&f.root.join("data"));
        assert!(!f.app.reserve_generation());
        assert_eq!(f.app.progress.ai_calls, before);
        assert_eq!(files(&f.root.join("data")), disk);
        assert_eq!(f.app.restore_runtime_evidence.test_host_spawn_attempts(), 0);
    });
    f.settle();
    assert_eq!(f.app.progress.ai_calls, before);
    assert!(f.app.reserve_generation());
    assert_eq!(f.app.progress.ai_calls.get(&today()).copied(), Some(1));
    assert_eq!(f.app.restore_runtime_evidence.test_host_spawn_attempts(), 0);
}
#[test]
#[cfg(debug_assertions)]
fn p1_settings_reject_without_losing_draft_or_leaking_to_deferred_persist() {
    let mut f = Fixture::new();
    f.app.begin_settings_edit();
    let old = f.app.progress.settings.minutes;
    f.app.settings_editor.draft.minutes = old + 1;
    while_held(&mut f, Phase::WriterHeld, |f| {
        reject(f.app.save_settings(&f.ctx));
        assert_eq!(f.app.settings_editor.draft.minutes, old + 1);
        assert_eq!(f.app.progress.settings.minutes, old);
        f.app.dirty = true;
        f.app.persist();
    });
    f.settle();
    assert_eq!(f.app.progress.settings.minutes, old);
    assert_eq!(f.app.settings_editor.draft.minutes, old + 1);
    f.app.save_settings(&f.ctx).unwrap();
    assert_eq!(f.app.progress.settings.minutes, old + 1);
}
#[test]
#[cfg(debug_assertions)]
fn p1_color_direct_save_rejects_and_keeps_editor_open() {
    let mut f = Fixture::new();
    f.app.begin_color_editor();
    assert!(f.app.color_editor.is_some());
    let editor = f.app.color_editor.as_mut().unwrap();
    editor.draft.page = wordweave5::store::TintChoice {
        rgb: [13, 71, 93],
        depth: 29,
    };
    editor.page_hex = "#0D475D".into();
    editor.page_depth_text = "29".into();
    let expected = f.app.effective_tint();
    while_held(&mut f, Phase::WriterHeld, |f| {
        let before = f.progress();
        reject(f.app.save_color_editor());
        assert!(f.app.color_editor.is_some());
        assert_eq!(f.progress(), before);
        assert_eq!(f.app.effective_tint(), expected);
    });
    f.settle();
    assert!(f.app.color_editor.is_some());
    assert_eq!(f.app.effective_tint(), expected);
    f.app.save_color_editor().unwrap();
    assert!(f.app.color_editor.is_none());
}
#[test]
#[cfg(debug_assertions)]
fn p2_conversation_create_and_delete_reject_without_queued_execution() {
    let mut f = Fixture::new();
    let id = f.app.progress.chats[0].id.clone();
    while_held(&mut f, Phase::WriterHeld, |f| {
        let before = f.progress();
        reject(f.app.create_conversation());
        reject(f.app.set_conversation_deleted(&id, true));
        assert_eq!(f.progress(), before);
    });
    f.settle();
    assert_eq!(f.app.progress.chats.len(), 1);
    assert!(f.app.progress.chats[0].deleted_at.is_none());
    f.app.create_conversation().unwrap();
    assert_eq!(f.app.progress.chats.len(), 2);
}
#[test]
#[cfg(debug_assertions)]
fn p2_attachment_rejects_before_asset_creation_and_keeps_draft() {
    let mut f = Fixture::new();
    let id = f.app.progress.chats[0].id.clone();
    let input = f.root.join("synthetic.txt");
    fs::write(&input, "合成添付").unwrap();
    f.app.progress.chats[0].draft = "合成の未送信文".into();
    while_held(&mut f, Phase::WriterHeld, |f| {
        let before = files(&f.root.join("data"));
        reject(f.app.attach_chat_file(&id, &input));
        assert_eq!(files(&f.root.join("data")), before);
        assert_eq!(f.app.progress.chats[0].draft, "合成の未送信文");
        assert!(f.app.progress.chats[0].draft_attachments.is_empty());
    });
    f.settle();
    assert!(f.app.progress.chats[0].draft_attachments.is_empty());
    f.app.attach_chat_file(&id, &input).unwrap();
    assert_eq!(f.app.progress.chats[0].draft_attachments.len(), 1);
}
#[test]
#[cfg(debug_assertions)]
fn p2_recording_save_retains_exact_wav_until_explicit_retry() {
    let mut f = Fixture::new();
    let id = f.app.progress.chats[0].id.clone();
    let bytes = wav();
    while_held(&mut f, Phase::WriterHeld, |f| {
        let before = files(&f.root.join("data"));
        f.app.save_chat_recording(&id, bytes.clone());
        assert!(
            f.app.unsaved_chat_audio == Some((id.clone(), bytes.clone())),
            "exact retained WAV or target differs"
        );
        assert_eq!(files(&f.root.join("data")), before);
    });
    f.settle();
    assert!(
        f.app.unsaved_chat_audio == Some((id.clone(), bytes.clone())),
        "exact retained WAV or target differs"
    );
    f.app.save_chat_recording(&id, bytes);
    assert!(f.app.unsaved_chat_audio.is_none());
}

// Independent follow-up: registered only through this existing test module.
#[cfg(debug_assertions)]
mod addendum {
    use super::*;

    fn closes(output: &egui::FullOutput) -> bool {
        output.viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Close))
        })
    }
    fn states(f: &Fixture) -> Vec<wordweave5::audio_history::AnalysisRunState> {
        use wordweave5::audio_history::HistoryReader;
        let storage = f.app.storage.as_ref().unwrap();
        let progress = storage.read_progress().unwrap();
        let reader = HistoryReader::new(storage);
        let view = reader.read_snapshot(progress.audio_history.as_ref());
        assert!(view.diagnostics.is_empty());
        view.trials
            .iter()
            .flat_map(|trial| {
                assert!(trial.diagnostics.is_empty());
                let reader = &reader;
                trial
                    .document
                    .analysis
                    .keys()
                    .map(move |id| reader.read_analysis(&trial.document, id).unwrap().run.state)
            })
            .collect()
    }
    fn during_retry<T>(f: &mut Fixture, action: impl FnOnce(&mut Fixture) -> T) -> T {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        h::install(
            &mut f.app,
            Some(Gate {
                phase: Phase::TerminalBeforeCommit,
                entered: entered_tx,
                release: release_rx,
            }),
            Fault::None,
        );
        h::retry(&mut f.app).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match entered_rx.try_recv() {
                Ok(()) => break,
                Err(mpsc::TryRecvError::Disconnected) => panic!("FIXTURE: retry gate lost"),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            f.app.poll_history_jobs();
            assert!(
                Instant::now() < deadline,
                "FIXTURE: retry never reached terminal commit"
            );
            if wait_for_gate(&entered_rx, deadline) {
                break;
            }
        }
        let (done_tx, done_rx) = mpsc::channel();
        let watchdog = thread::spawn(move || {
            let responsive = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            let _ = release_tx.send(());
            responsive
        });
        let result = action(f);
        let _ = done_tx.send(());
        assert!(watchdog.join().unwrap(), "UI blocked during terminal retry");
        result
    }

    #[test]
    fn h_exit_retry_save_failure_reprompts_and_success_closes_after_exact_save() {
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let before = h::probe(&f.app);
        let retained = before
            .retained
            .clone()
            .expect("FIXTURE: terminal result absent");
        let output = harness_tests::frame(&f.ctx, &mut f.app, true);
        assert!(!closes(&output));
        assert!(h::probe(&f.app).exit_confirmation);
        h::install(&mut f.app, None, Fault::TerminalSaveOnce);
        h::choose_exit(&mut f.app, ExitChoice::RetrySave);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let out = harness_tests::frame(&f.ctx, &mut f.app, false);
            assert!(!closes(&out), "failed save must not permit Close");
            let p = h::probe(&f.app);
            if !p.worker && p.exit_confirmation {
                break;
            }
            assert!(Instant::now() < deadline);
            wait_for_progress(deadline);
        }
        assert!(
            h::probe(&f.app).retained == Some(retained.clone()),
            "retry lost exact request/result"
        );
        h::choose_exit(&mut f.app, ExitChoice::RetrySave);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let out = harness_tests::frame(&f.ctx, &mut f.app, false);
            if closes(&out) {
                let p = h::probe(&f.app);
                assert!(!p.worker && !p.writer_pending && p.retained.is_none());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "successful exit retry never released Close"
            );
            wait_for_progress(deadline);
        }
        let saved = read_trials(&f.app);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].runs.len(), 1);
        assert_eq!(saved[0].runs[0].run, retained.run);
        assert!(saved[0].runs[0].report.as_deref() == Some(retained.report.as_slice()));
        assert_eq!(h::probe(&f.app).analyses, before.analyses);
        assert_eq!(h::probe(&f.app).decodes, before.decodes);
    }

    #[test]
    fn h_pending_terminal_owned_by_worker_survives_rejected_replacement_and_close_cancel() {
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let before = h::probe(&f.app);
        let retained = before
            .retained
            .clone()
            .expect("FIXTURE: missing pending result");
        during_retry(&mut f, |f| {
            let p = h::probe(&f.app);
            assert!(p.worker && p.writer_pending);
            blocked(&f.app);
            // A worker owns the request here. Do not require a duplicate UI copy.
            assert!(start_synthetic(&mut f.app, wav(), "上書き拒否", None, Fault::None).is_err());
            assert!(h::retry(&mut f.app).is_err());
            let output = harness_tests::frame(&f.ctx, &mut f.app, true);
            assert!(!closes(&output));
            assert!(h::probe(&f.app).exit_confirmation);
            let generation = h::probe(&f.app).generation;
            h::choose_exit(&mut f.app, ExitChoice::Cancel);
            assert_eq!(h::probe(&f.app).generation, generation);
            assert!(!h::probe(&f.app).cancel_requested);
        });
        f.settle();
        let saved = read_trials(&f.app);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].trial, retained.trial);
        assert_eq!(saved[0].runs.len(), 1);
        assert_eq!(saved[0].runs[0].run, retained.run);
        assert!(saved[0].runs[0].report.as_deref() == Some(retained.report.as_slice()));
        assert_eq!(h::probe(&f.app).analyses, before.analyses);
    }

    #[test]
    fn h_running_before_commit_cancel_preserves_original_without_publishing_run() {
        let mut f = Fixture::new();
        while_held(&mut f, Phase::RunningBeforeCommit, |f| {
            assert!(states(f).is_empty());
            h::cancel(&mut f.app);
            blocked(&f.app);
        });
        f.settle();
        let saved = read_trials(&f.app);
        assert_eq!(saved.len(), 1);
        assert!(saved[0].original == wav());
        assert!(saved[0].runs.is_empty());
        assert_eq!(h::probe(&f.app).analyses, 0);
    }

    #[test]
    fn h_running_after_commit_cancel_records_same_run_cancelled_without_analysis() {
        use wordweave5::audio_history::AnalysisRunState;
        let mut f = Fixture::new();
        let running = while_held(&mut f, Phase::RunningAfterCommit, |f| {
            assert_eq!(states(f), vec![AnalysisRunState::Running]);
            let saved = read_trials(&f.app);
            h::cancel(&mut f.app);
            blocked(&f.app);
            saved
        });
        f.settle();
        let saved = read_trials(&f.app);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].trial, running[0].trial);
        assert!(saved[0].original == running[0].original);
        assert_eq!(saved[0].runs.len(), 1);
        assert_eq!(saved[0].runs[0].run, running[0].runs[0].run);
        assert_eq!(states(&f), vec![AnalysisRunState::Cancelled]);
        assert!(saved[0].runs[0].report.is_none());
        assert_eq!(h::probe(&f.app).analyses, 0);
    }

    #[test]
    fn h_terminal_after_commit_cancel_does_not_erase_committed_result() {
        let mut f = Fixture::new();
        let committed = while_held(&mut f, Phase::TerminalAfterCommit, |f| {
            let saved = read_trials(&f.app);
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].runs.len(), 1);
            assert!(saved[0].runs[0].report.is_some());
            h::cancel(&mut f.app);
            saved
        });
        f.settle();
        assert_eq!(read_trials(&f.app), committed);
    }

    #[test]
    fn p_settings_export_refuses_existing_and_new_targets_before_any_write() {
        let mut f = Fixture::new();
        let existing = f.root.join("settings-export.txt");
        let absent = f.root.join("new-settings-export.txt");
        fs::write(&existing, b"preserve existing export").unwrap();
        while_held(&mut f, Phase::WriterHeld, |f| {
            reject(f.app.write_settings_export(&existing, b"must not replace"));
            reject(f.app.write_settings_export(&absent, b"must not create"));
            assert_eq!(fs::read(&existing).unwrap(), b"preserve existing export");
            assert!(!absent.exists());
        });
        f.settle();
        assert_eq!(fs::read(&existing).unwrap(), b"preserve existing export");
        assert!(!absent.exists());
        f.app
            .write_settings_export(&absent, b"explicit export")
            .unwrap();
        assert_eq!(fs::read(&absent).unwrap(), b"explicit export");
    }
}

// R2 author-owned regression module; uses existing production/test entry points.
// No test executes a physical device, credential store, transport, or external executable.
#[cfg(debug_assertions)]
mod r2 {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    fn close_sent(out: &egui::FullOutput) -> bool {
        out.viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Close))
        })
    }
    fn text(out: &egui::FullOutput) -> String {
        let mut result = String::new();
        for shape in &out.shapes {
            harness_tests::shape_text(&shape.shape, &mut result);
        }
        result
    }
    fn finished_without_poll(f: &Fixture) {
        let until = Instant::now() + Duration::from_secs(10);
        while !h::probe(&f.app).worker_finished {
            assert!(Instant::now() < until, "FIXTURE: worker did not finish");
            wait_for_progress(until);
        }
    }
    fn lock_progress(f: &Fixture) -> fs::File {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(f.root.join("data/progress.json"))
            .unwrap()
    }

    #[test]
    fn ordinary_flush_failure_requires_rescue_and_new_explicit_exit_decision() {
        let mut f = Fixture::new();
        let normal_saves = h::probe(&f.app).normal_saves;
        while_held(&mut f, Phase::TerminalAfterCommit, |f| {
            f.app.progress.chats[0].draft = "救済すべき未保存の合成会話".into();
            f.app.dirty = true;
            f.app.persist();
            assert!(h::probe(&f.app).deferred_persist);
        });
        // The real history write has finished. Only its deferred ordinary save
        // is obstructed; do not confuse a history worker failure with this bug.
        finished_without_poll(&f);
        let history = read_trials(&f.app);
        assert_eq!(history.len(), 1);
        assert!(history[0].runs[0].report.is_some());
        let before = fs::read(f.root.join("data/progress.json")).unwrap();
        let lock = lock_progress(&f);
        let out = harness_tests::frame(&f.ctx, &mut f.app, false);
        drop(lock); // Always restores real I/O before any subsequent assertion.
        assert!(!close_sent(&out));
        assert!(
            f.app.fatal.is_some() && f.app.dirty,
            "FIXTURE: ordinary save did not fail"
        );
        assert!(h::probe(&f.app).deferred_persist);
        assert_eq!(h::probe(&f.app).normal_saves, normal_saves);
        assert!(fs::read(f.root.join("data/progress.json")).unwrap() == before);
        assert_eq!(read_trials(&f.app), history);
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        assert!(!close_sent(&out));
        assert!(h::probe(&f.app).exit_confirmation);
        h::choose_exit(&mut f.app, ExitChoice::Cancel);
        assert!(!h::probe(&f.app).exit_confirmation);
        let rescue = f.root.join("rescued-progress.json");
        // Same serialization and public writer used by settings export; no
        // inaccessible private UI function or fabricated successful save.
        let bytes = serde_json::to_vec_pretty(&f.app.progress).unwrap();
        f.app.write_settings_export(&rescue, &bytes).unwrap();
        let recovered: serde_json::Value =
            serde_json::from_slice(&fs::read(&rescue).unwrap()).unwrap();
        assert_eq!(recovered["chats"][0]["draft"], "救済すべき未保存の合成会話");
        assert_eq!(recovered["audio_history"], f.progress()["audio_history"]);
        assert!(f.app.dirty && f.app.fatal.is_some());
        for _ in 0..2 {
            let out = harness_tests::frame(&f.ctx, &mut f.app, false);
            assert!(!close_sent(&out), "export is not exit consent");
        }
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        let notice = text(&out);
        assert!(!close_sent(&out));
        assert!(
            notice.contains("未保存") && (notice.contains("学習") || notice.contains("通常")),
            "exit must disclose unsaved ordinary progress, not just saved history"
        );
        h::choose_exit(&mut f.app, ExitChoice::Discard);
        let mut closed = false;
        for _ in 0..10 {
            let out = harness_tests::frame(&f.ctx, &mut f.app, false);
            if close_sent(&out) {
                closed = true;
                break;
            }
        }
        assert!(
            closed,
            "explicitly acknowledged rescued ordinary-save failure cannot trap exit forever"
        );
        assert_eq!(read_trials(&f.app), history);
        assert!(fs::read(f.root.join("data/progress.json")).unwrap() == before);
        assert_eq!(h::probe(&f.app).normal_saves, normal_saves);
    }

    #[test]
    fn exit_confirmation_still_stops_thirty_second_chat_and_study_recorders() {
        use crate::media::c0_recorder_tests::{pcm, synthetic, Case};
        for chat in [false, true] {
            let mut f = Fixture::new();
            f.start(None, Fault::TerminalSaveOnce);
            f.settle();
            let retained = h::probe(&f.app)
                .retained
                .expect("FIXTURE: unsaved history report");
            let id = f.app.progress.chats[0].id.clone();
            if chat {
                let assets = f.root.join("data/assets");
                assert!(!assets.exists());
                fs::write(assets, b"synthetic recording-save blocker").unwrap();
            }
            let mut witness = None;
            f.app
                .start_host_recording_with(chat.then(|| id.clone()), |attempt| {
                    witness = Some(attempt.witness());
                    synthetic(
                        attempt,
                        Case {
                            samples: vec![1000; 480_000],
                            ..Case::default()
                        },
                    )
                });
            let witness = witness.unwrap();
            assert!(f.app.recorder.is_some());
            let out = harness_tests::frame(&f.ctx, &mut f.app, true);
            assert!(!close_sent(&out));
            assert!(h::probe(&f.app).exit_confirmation);
            assert!(
                f.app.recorder.is_none(),
                "history confirmation skipped recorder deadline maintenance"
            );
            let captured = if chat {
                let (target, bytes) = f
                    .app
                    .unsaved_chat_audio
                    .as_ref()
                    .expect("chat capture must remain unsaved");
                assert_eq!(target, &id);
                bytes
            } else {
                f.app
                    .wav
                    .as_ref()
                    .expect("study capture must remain in memory")
            };
            assert!(pcm(captured) == vec![1000; 480_000], "captured PCM changed");
            assert!(witness.snapshot().data_gone && witness.snapshot().error_gone);
            assert!(h::probe(&f.app).retained == Some(retained));
            if chat {
                fs::remove_file(f.root.join("data/assets")).unwrap();
            }
        }
    }

    #[test]
    fn exit_confirmation_still_stops_thirty_second_qwen_recorder_without_discard() {
        use super::super::qwen_reading_ui::{
            c0_qwen_owner_tests as q, c0_recorder_owner_tests as r,
        };
        use crate::media::c0_recorder_tests::{pcm, Case};
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let retained = h::probe(&f.app)
            .retained
            .expect("FIXTURE: unsaved history report");
        let mut dialog = q::bound(f.app.restore_runtime_evidence.clone());
        let witness = r::start(
            &mut dialog,
            Case {
                samples: vec![1000; 480_000],
                ..Case::default()
            },
        );
        f.app.qwen_dialog = Some(dialog);
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        assert!(!close_sent(&out));
        assert!(h::probe(&f.app).exit_confirmation);
        assert!(
            witness.snapshot().data_gone && witness.snapshot().error_gone,
            "history confirmation skipped Qwen recorder deadline maintenance"
        );
        let dialog = f
            .app
            .qwen_dialog
            .as_ref()
            .expect("history prompt must not discard Qwen input");
        assert!(
            pcm(dialog
                .raw_audio
                .as_ref()
                .expect("captured Qwen WAV retained"))
                == vec![1000; 480_000]
        );
        assert!(q::dto(dialog).has_raw_audio);
        assert!(h::probe(&f.app).retained == Some(retained));
    }

    fn saved_b_then_finished_a(
        f: &mut Fixture,
    ) -> (String, wordweave5::audio_history::jobs::SavedTrial) {
        use wordweave5::audio_history::jobs::{DraftMetadata, HistoryWorker, SaveDraft};
        use wordweave5::audio_history::{
            CaptureProfile, Origin, PracticeClaim, Sha256, SourceTag, TrialId,
        };
        let version = Sha256::parse(&"b".repeat(64)).unwrap();
        let mut capture = CaptureProfile {
            device: None,
            distance: None,
            gain: None,
            environment: None,
            confirmed_at: None,
            version: version.clone(),
        };
        capture.version = wordweave5::audio_history::hash_capture(&capture).unwrap();
        let mut bytes = wav();
        *bytes.last_mut().unwrap() ^= 1;
        let draft = SaveDraft::new(
            qwen_audio::AudioInput::parse(bytes).unwrap(),
            DraftMetadata {
                source: SourceTag {
                    host: "wordweave5".into(),
                    id: "r2-B".into(),
                    version: version.as_str().into(),
                },
                reference: "別試行Bの合成参照".into(),
                origin: Origin::CapturedWav,
                warnings: vec![],
                capture,
                claim: PracticeClaim::Reference,
            },
        )
        .unwrap();
        f.app.start_save(draft, false).unwrap();
        f.settle();
        let b = read_trials(&f.app);
        assert_eq!(b.len(), 1);
        assert!(b[0].runs.is_empty());
        f.start(None, Fault::None);
        f.settle();
        let rows = read_trials(&f.app);
        assert_eq!(rows.len(), 2);
        let a = rows
            .iter()
            .find(|r| r.reference == "合成参照A")
            .unwrap()
            .trial
            .clone();
        let worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
        let saved = worker
            .load_saved(&TrialId::parse(&b[0].trial).unwrap())
            .unwrap();
        (a, saved)
    }
    fn start_b_at_running_commit(
        f: &mut Fixture,
        b: wordweave5::audio_history::jobs::SavedTrial,
    ) -> mpsc::Sender<()> {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        h::install(
            &mut f.app,
            Some(Gate {
                phase: Phase::RunningBeforeCommit,
                entered: entered_tx,
                release: release_rx,
            }),
            Fault::None,
        );
        f.app.start_analysis(b).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            match entered_rx.try_recv() {
                Ok(()) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    panic!("FIXTURE: B running gate disconnected")
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            f.app.poll_history_jobs();
            assert!(Instant::now() < until);
            if wait_for_gate(&entered_rx, until) {
                break;
            }
        }
        release_tx
    }

    #[test]
    fn prepare_exit_discloses_b_instead_of_previous_saved_a() {
        let mut f = Fixture::new();
        let (a, b) = saved_b_then_finished_a(&mut f);
        let b_id = b.trial_id().as_str().to_owned();
        let release = start_b_at_running_commit(&mut f, b);
        let actual = h::active_target(&f.app).expect("B must be the active target");
        assert_eq!(actual.0, b_id);
        let b_run = actual
            .1
            .expect("Running commit attempt must identify its run");
        let a_runs = read_trials(&f.app)
            .into_iter()
            .find(|row| row.trial == a)
            .unwrap()
            .runs;
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        let notice = text(&out);
        let _ = release.send(());
        assert!(!close_sent(&out));
        assert!(
            notice.contains(&b_id),
            "current B trial is missing from exit disclosure"
        );
        assert!(
            !notice.contains(&a),
            "exit disclosure incorrectly names previous A trial"
        );
        assert!(
            notice.contains(&b_run),
            "current B run is missing from exit disclosure"
        );
        assert!(
            a_runs.iter().all(|run| !notice.contains(&run.run)),
            "old A run was disclosed as current"
        );
        h::choose_exit(&mut f.app, ExitChoice::Cancel);
        f.settle();
    }

    #[test]
    fn running_save_failure_exit_discloses_b_instead_of_previous_saved_a() {
        let mut f = Fixture::new();
        let (a, b) = saved_b_then_finished_a(&mut f);
        let b_id = b.trial_id().as_str().to_owned();
        let release = start_b_at_running_commit(&mut f, b);
        let actual = h::active_target(&f.app).expect("B must be the active target");
        assert_eq!(actual.0, b_id);
        let b_run = actual
            .1
            .clone()
            .expect("Running commit attempt must identify its run");
        let a_runs = read_trials(&f.app)
            .into_iter()
            .find(|row| row.trial == a)
            .unwrap()
            .runs;
        let lock = lock_progress(&f);
        let _ = release.send(());
        finished_without_poll(&f);
        drop(lock);
        f.settle();
        assert_eq!(
            h::active_target(&f.app),
            Some(actual),
            "failed Running save lost its actual target"
        );
        let rows = read_trials(&f.app);
        assert!(
            rows.iter()
                .find(|r| r.trial == b_id)
                .unwrap()
                .runs
                .is_empty(),
            "FIXTURE: Running save unexpectedly succeeded"
        );
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        let notice = text(&out);
        assert!(!close_sent(&out));
        assert!(
            notice.contains(&b_id),
            "failed B Running save is missing from exit disclosure"
        );
        assert!(
            !notice.contains(&a),
            "failed B save is disclosed as previous A"
        );
        assert!(
            notice.contains(&b_run),
            "failed B run is missing from exit disclosure"
        );
        assert!(
            a_runs.iter().all(|run| !notice.contains(&run.run)),
            "old A run was disclosed as failed B"
        );
    }

    #[test]
    fn live_error_stops_chat_and_study_before_deadline_during_history_confirmation() {
        use crate::media::c0_recorder_tests::{pcm, synthetic, Case};
        for chat in [false, true] {
            let mut f = Fixture::new();
            f.start(None, Fault::TerminalSaveOnce);
            f.settle();
            let retained = h::probe(&f.app).retained.expect("unsaved history result");
            let id = f.app.progress.chats[0].id.clone();
            if chat {
                let assets = f.root.join("data/assets");
                assert!(!assets.exists());
                fs::write(assets, b"synthetic save blocker").unwrap();
            }
            let case = Case {
                warning: Some("synthetic live input failure".into()),
                ..Case::default()
            };
            let input = case.probe.clone();
            let mut witness = None;
            f.app
                .start_host_recording_with(chat.then(|| id.clone()), |attempt| {
                    witness = Some(attempt.witness());
                    synthetic(attempt, case)
                });
            let witness = witness.unwrap();
            assert!(f.app.recorder.as_ref().unwrap().elapsed() < Duration::from_secs(30));
            assert!(f.app.recorder.as_ref().unwrap().error().is_none());
            input.set_live_error("synthetic live input failure");
            assert!(f.app.recorder.as_ref().unwrap().error().is_some());
            assert_eq!(
                input.calls().2,
                0,
                "injection itself must not stop the recorder"
            );
            let out = harness_tests::frame(&f.ctx, &mut f.app, true);
            assert!(!close_sent(&out));
            assert!(h::probe(&f.app).exit_confirmation);
            assert!(
                f.app.recorder.is_none(),
                "faulted recorder was skipped by history confirmation"
            );
            let bytes = if chat {
                let (target, bytes) = f.app.unsaved_chat_audio.as_ref().expect("unsaved chat WAV");
                assert_eq!(target, &id);
                bytes
            } else {
                f.app.wav.as_ref().expect("unsaved study WAV")
            };
            assert!(pcm(bytes) == vec![1000; 4000], "partial PCM changed");
            assert!(witness.snapshot().data_gone && witness.snapshot().error_gone);
            assert_eq!(input.calls().2, 1);
            assert!(h::probe(&f.app).retained == Some(retained));
            if chat {
                fs::remove_file(f.root.join("data/assets")).unwrap();
            }
        }
    }

    #[test]
    fn live_error_stops_qwen_before_deadline_and_keeps_partial_wav() {
        use super::super::qwen_reading_ui::{
            c0_qwen_owner_tests as q, c0_recorder_owner_tests as r,
        };
        use crate::media::c0_recorder_tests::{pcm, Case};
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let retained = h::probe(&f.app).retained.expect("unsaved history result");
        let mut dialog = q::bound(f.app.restore_runtime_evidence.clone());
        let case = Case {
            warning: Some("synthetic live input failure".into()),
            ..Case::default()
        };
        let input = case.probe.clone();
        let witness = r::start(&mut dialog, case);
        input.set_live_error("synthetic live input failure");
        assert_eq!(input.calls().2, 0);
        f.app.qwen_dialog = Some(dialog);
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        assert!(!close_sent(&out));
        assert!(h::probe(&f.app).exit_confirmation);
        assert!(witness.snapshot().data_gone && witness.snapshot().error_gone);
        assert_eq!(input.calls().2, 1);
        let dialog = f
            .app
            .qwen_dialog
            .as_ref()
            .expect("Qwen input must not be discarded");
        assert!(pcm(dialog.raw_audio.as_ref().expect("partial WAV")) == vec![1000; 4000]);
        assert!(q::dto(dialog).has_raw_audio);
        assert!(h::probe(&f.app).retained == Some(retained));
    }

    #[test]
    fn reissued_close_rejects_new_work_in_the_same_ui_call_and_preserves_result() {
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let before = h::probe(&f.app);
        let disk = files(&f.root.join("data"));
        let out = f.ctx.run(egui::RawInput::default(), |ctx| {
            f.app.reissue_close(ctx);
            assert!(h::probe(&f.app).exit_confirmation);
            assert!(start_synthetic(
                &mut f.app,
                wav(),
                "終了受理と同frameの拒否",
                None,
                Fault::None
            )
            .is_err());
        });
        assert!(!close_sent(&out));
        assert!(!h::probe(&f.app).worker);
        assert!(h::probe(&f.app).retained == before.retained);
        assert_eq!(files(&f.root.join("data")), disk);
        h::choose_exit(&mut f.app, ExitChoice::Cancel);
        assert_eq!(h::probe(&f.app).generation, before.generation);
    }

    #[test]
    fn explicit_chat_media_discard_does_not_authorize_history_result_discard() {
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let retained = h::probe(&f.app).retained.expect("history report");
        f.app.unsaved_chat_audio = Some((f.app.progress.chats[0].id.clone(), wav()));
        f.app.annotation.text = "明示破棄対象の合成注釈".into();
        f.app.exit_media_requested = true;
        let out = f.ctx.run(egui::RawInput::default(), |ctx| {
            f.app.discard_unsaved_media_and_exit(ctx)
        });
        assert!(f.app.unsaved_chat_audio.is_none() && f.app.annotation.text.is_empty());
        assert!(!close_sent(&out));
        assert!(h::probe(&f.app).exit_confirmation);
        assert!(h::probe(&f.app).retained == Some(retained.clone()));
        h::choose_exit(&mut f.app, ExitChoice::Cancel);
        assert!(h::probe(&f.app).retained == Some(retained));
    }

    #[test]
    fn chat_media_completion_reissues_close_without_discarding_history_result() {
        let mut f = Fixture::new();
        f.start(None, Fault::TerminalSaveOnce);
        f.settle();
        let retained = h::probe(&f.app).retained.expect("history report");
        f.app.page = Page::Chat;
        f.app.chat_media_open = true;
        f.app.exit_media_requested = true;
        assert!(f.app.unsaved_chat_audio.is_none() && f.app.annotation.text.is_empty());
        let out = f.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1120.0, 850.0),
                )),
                ..Default::default()
            },
            |ctx| f.app.chat_media_windows(ctx, true),
        );
        assert!(!f.app.exit_media_requested && !f.app.chat_media_open);
        assert!(!close_sent(&out));
        assert!(h::probe(&f.app).exit_confirmation);
        assert!(h::probe(&f.app).retained == Some(retained));
    }

    fn click_existing_exit_dialog(f: &mut Fixture, color: bool, label: &str) -> egui::FullOutput {
        fn label_rect(shape: &egui::epaint::Shape, label: &str) -> Option<egui::Rect> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == label => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                egui::epaint::Shape::Vec(parts) => parts.iter().find_map(|s| label_rect(s, label)),
                _ => None,
            }
        }
        let mut draw = |events| {
            f.ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1120.0, 850.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if color {
                        f.app.color_editor_window(ctx);
                    } else {
                        f.app.settings_leave_dialog(ctx);
                    }
                },
            )
        };
        for _ in 0..2 {
            draw(vec![]);
        }
        let out = draw(vec![]);
        let position = out
            .shapes
            .iter()
            .find_map(|s| {
                label_rect(&s.shape, label).filter(|rect| s.clip_rect.contains_rect(*rect))
            })
            .expect("actual exit action must be visible")
            .center();
        draw(vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        draw(vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ])
    }

    #[test]
    fn settings_and_color_exit_choices_keep_separate_history_consent() {
        for (color, save, label) in [
            (false, true, "保存して進む"),
            (false, false, "破棄して進む"),
            (true, true, "保存して終了"),
            (true, false, "破棄して終了"),
        ] {
            let mut f = Fixture::new();
            f.start(None, Fault::TerminalSaveOnce);
            f.settle();
            let retained = h::probe(&f.app).retained.expect("unsaved history report");
            let old_minutes = f.app.progress.settings.minutes;
            let old_color = f.app.progress.settings.page_tint;
            let new_color = wordweave5::store::TintChoice {
                rgb: [13, 71, 93],
                depth: 29,
            };
            if color {
                f.app.begin_color_editor();
                let editor = f.app.color_editor.as_mut().unwrap();
                editor.draft.page = new_color;
                editor.page_hex = "#0D475D".into();
                editor.page_depth_text = "29".into();
                editor.leave_close = true;
            } else {
                f.app.begin_settings_edit();
                f.app.settings_editor.draft.minutes = old_minutes + 1;
                f.app.settings_editor.leave = Some(super::super::settings_edit::Destination::Close);
            }
            // Drive the actual existing dialog, including its real save/discard
            // action; do not reproduce that action in a test adapter.
            let out = click_existing_exit_dialog(&mut f, color, label);
            assert!(!close_sent(&out));
            assert!(h::probe(&f.app).exit_confirmation);
            assert!(h::probe(&f.app).retained == Some(retained.clone()));
            if color {
                assert_eq!(
                    f.app.progress.settings.page_tint,
                    if save { new_color } else { old_color }
                );
            } else {
                assert_eq!(
                    f.app.progress.settings.minutes,
                    if save { old_minutes + 1 } else { old_minutes }
                );
            }
            h::choose_exit(&mut f.app, ExitChoice::Cancel);
            assert!(h::probe(&f.app).retained == Some(retained));
        }
    }
}

#[path = "../../tools/qwen-audio/tests/fixtures/reuse/mod.rs"]
mod advice_wire;

#[cfg(all(debug_assertions, not(feature = "early-trial")))]
mod saved_advice_host {
    use super::*;
    use std::sync::{atomic::Ordering, Arc};
    use wordweave5::audio_history::jobs::{HistoryWorker, SavedTrial};
    use wordweave5::audio_history::{
        AdviceRunState, AdviceView, HistoryReader, SendCertainty, TrialId,
    };
    use wordweave5::qwen_reading::PreparedId;

    // One existing lease, one real WordApp. Never construct a second Fixture while this lives.
    // Keep these helpers in one module; B-U/5A can use explicitly widened cfg(test) visibility later.
    struct AdviceFixture {
        host: Fixture,
        credentials: Arc<advice_wire::Store>,
        wire: Arc<advice_wire::Wire>,
        saved: SavedTrial,
        original_analysis: Vec<DiskTrial>,
    }
    impl AdviceFixture {
        fn new(reply: advice_wire::Reply) -> Self {
            let mut host = Fixture::new();
            let credentials = advice_wire::Store::configured();
            let wire = advice_wire::Wire::new(reply);
            h::install_advice(&mut host.app, credentials.clone(), wire.clone());
            start_synthetic(
                &mut host.app,
                wav(),
                advice_wire::REFERENCE,
                None,
                Fault::None,
            )
            .unwrap();
            host.settle();
            let original_analysis = read_trials(&host.app);
            assert_eq!(original_analysis.len(), 1);
            assert_eq!(original_analysis[0].runs.len(), 1);
            assert!(
                original_analysis[0].runs[0].report.is_some(),
                "FIXTURE: prior local result required"
            );
            let saved = HistoryWorker::for_store(host.app.storage.as_ref().unwrap())
                .unwrap()
                .load_saved(&TrialId::parse(&original_analysis[0].trial).unwrap())
                .unwrap();
            ready(&host.app);
            Self {
                host,
                credentials,
                wire,
                saved,
                original_analysis,
            }
        }
        fn prepare(&mut self) -> PreparedId {
            self.host
                .app
                .prepare_saved_advice(self.saved.clone())
                .unwrap();
            blocked(&self.host.app);
            self.host.settle();
            blocked(&self.host.app);
            let preview = h::preview(&self.host.app)
                .expect("FIXTURE: genuine preparation must expose confirmation");
            assert_eq!(preview.reference, advice_wire::REFERENCE);
            self.posts(0);
            preview.id
        }
        fn send(&mut self, id: PreparedId) {
            self.host.app.send_saved_advice(id, &self.saved).unwrap();
        }
        fn posts(&self, count: usize) {
            assert_eq!(self.wire.count(), count);
            assert_eq!(h::probe(&self.host.app).posts, Some(count));
        }
        fn advice(&self) -> Vec<AdviceView> {
            let storage = self.host.app.storage.as_ref().unwrap();
            let current = HistoryWorker::for_store(storage)
                .unwrap()
                .load_saved(self.saved.trial_id())
                .unwrap();
            let reader = HistoryReader::new(storage);
            current
                .trial()
                .advice
                .keys()
                .map(|id| reader.read_advice(current.trial(), id).unwrap())
                .collect()
        }
        fn preserved(&self) {
            assert_eq!(read_trials(&self.host.app), self.original_analysis);
        }
        fn editor(&mut self) {
            let mut editor = super::super::qwen_settings::QwenConnectionEditor::new(
                self.host.app.qwen_store.clone(),
            )
            .unwrap();
            editor.bind_runtime_evidence(self.host.app.restore_runtime_evidence.clone());
            *editor.key = "synthetic-new-host-key-never-real".into();
            self.host.app.qwen_settings = Some(editor);
        }
        fn wait_posts(&mut self, count: usize) {
            let until = Instant::now() + Duration::from_secs(10);
            while self.wire.count() != count {
                self.host.app.poll_history_jobs();
                assert!(
                    Instant::now() < until,
                    "FIXTURE: transport entry not reached"
                );
                wait_for_progress(until);
            }
            self.posts(count);
        }
    }
    fn at_phase<T>(
        f: &mut AdviceFixture,
        phase: Phase,
        start: impl FnOnce(&mut AdviceFixture),
        action: impl FnOnce(&mut AdviceFixture) -> T,
    ) -> T {
        at_phase_with_fault(f, phase, Fault::None, start, action)
    }
    fn at_phase_with_fault<T>(
        f: &mut AdviceFixture,
        phase: Phase,
        fault: Fault,
        start: impl FnOnce(&mut AdviceFixture),
        action: impl FnOnce(&mut AdviceFixture) -> T,
    ) -> T {
        let (entered, rx) = mpsc::channel();
        let (release, released) = mpsc::channel();
        h::install(
            &mut f.host.app,
            Some(Gate {
                phase,
                entered,
                release: released,
            }),
            fault,
        );
        // An unwind drops release, allowing the fixture worker to unwind/join instead of deadlocking.
        start(f);
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if wait_for_gate(&rx, until) {
                break;
            }
            f.host.app.poll_history_jobs();
            assert!(
                Instant::now() < until,
                "FIXTURE: advice worker did not reach requested phase"
            );
        }
        let (done, done_rx) = mpsc::channel();
        let watchdog = thread::spawn(move || {
            let responsive = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            let _ = release.send(());
            responsive
        });
        let result = action(f);
        let _ = done.send(());
        assert!(
            watchdog.join().unwrap(),
            "BEHAVIOR RED: host action blocked on worker"
        );
        result
    }
    fn terminal_success(f: &AdviceFixture) {
        f.posts(1);
        f.preserved();
        let runs = f.advice();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.state, AdviceRunState::Assessed);
        assert_eq!(runs[0].run.send, SendCertainty::ResponseReceived);
        assert!(runs[0].result.is_some());
        assert!(h::probe(&f.host.app).retained.is_none());
        ready(&f.host.app);
    }

    #[test]
    fn bh01_real_saved_path_preserves_analysis_and_joins_before_ready() {
        let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
        let id = f.prepare();
        let before = h::probe(&f.host.app);
        at_phase(
            &mut f,
            Phase::CompletionSent,
            |f| f.send(id),
            |f| {
                f.posts(1);
                assert_eq!(
                    f.wire.dropped.load(Ordering::SeqCst),
                    1,
                    "transport future released before host adoption"
                );
                blocked(&f.host.app);
                assert!(h::probe(&f.host.app).worker);
                assert!(!h::probe(&f.host.app).writer_pending);
                let disk = files(&f.host.root.join("data"));
                for _ in 0..3 {
                    blocked(&f.host.app);
                }
                assert_eq!(files(&f.host.root.join("data")), disk);
                assert_eq!(f.advice()[0].run.state, AdviceRunState::Sending);
                h::hide(&mut f.host.app);
            },
        );
        f.host.settle();
        terminal_success(&f);
        let after = h::probe(&f.host.app);
        assert_eq!(after.analyses, before.analyses);
        assert_eq!(after.decodes, before.decodes);
        f.wire.assert_request(0, advice_wire::HOST, &wav());
        assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
        f.posts(1);
    }

    #[test]
    fn bh02_editor_failure_retains_confirmation_success_invalidates_before_finish() {
        for saved in [false, true] {
            let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
            let id = f.prepare();
            let generation = h::connection_generation(&f.host.app);
            f.editor();
            f.host.app.finish_qwen_settings();
            assert_eq!(h::connection_generation(&f.host.app), generation);
            assert_eq!(h::preview(&f.host.app).unwrap().id, id);
            f.editor();
            assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
            f.credentials.fail_save.store(!saved, Ordering::SeqCst);
            let result = f.host.app.qwen_settings.as_mut().unwrap().save();
            assert_eq!(result.is_ok(), saved);
            assert_eq!(
                h::connection_generation(&f.host.app),
                generation + u64::from(saved)
            );
            assert_eq!(
                h::preview(&f.host.app).map(|p| p.id),
                if saved { None } else { Some(id) }
            );
            f.host.app.finish_qwen_settings();
            assert_eq!(
                h::connection_generation(&f.host.app),
                generation + u64::from(saved)
            );
            if saved {
                assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
            } else {
                f.send(id);
                f.host.settle();
                terminal_success(&f);
            }
            f.posts(usize::from(!saved));
            f.preserved();
        }
    }

    #[test]
    fn bh02_send_acceptance_locks_settings_until_start_then_pending_unlocks() {
        for phase in [Phase::AdviceBegin, Phase::SendingVerified] {
            let mut f = AdviceFixture::new(advice_wire::Reply::Pending);
            let id = f.prepare();
            let generation = h::connection_generation(&f.host.app);
            at_phase(
                &mut f,
                phase,
                |f| f.send(id),
                |f| {
                    f.posts(0);
                    blocked(&f.host.app);
                    assert!(h::settings_locked(&f.host.app));
                    f.editor();
                    let saves = f.credentials.saves.load(Ordering::SeqCst);
                    assert!(f.host.app.qwen_settings.as_mut().unwrap().save().is_err());
                    assert_eq!(f.credentials.saves.load(Ordering::SeqCst), saves);
                    assert_eq!(h::connection_generation(&f.host.app), generation);
                    f.host.app.finish_qwen_settings();
                },
            );
            f.wait_posts(1);
            f.host.app.poll_history_jobs();
            assert!(!h::settings_locked(&f.host.app));
            assert!(!h::probe(&f.host.app).writer_pending);
            blocked(&f.host.app);
            f.editor();
            f.host.app.qwen_settings.as_mut().unwrap().save().unwrap();
            assert_eq!(h::connection_generation(&f.host.app), generation + 1);
            f.host.app.finish_qwen_settings();
            h::cancel(&mut f.host.app);
            f.host.settle();
            f.posts(1);
            let runs = f.advice();
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].run.state, AdviceRunState::Failed);
            assert_eq!(runs[0].run.send, SendCertainty::MayHaveBeenSent);
            f.preserved();
        }
    }

    #[test]
    fn bh03_hide_discards_unaccepted_confirmation_and_delayed_preparation() {
        for preparing in [false, true] {
            let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
            if preparing {
                at_phase(
                    &mut f,
                    Phase::AdvicePrepare,
                    |f| f.host.app.prepare_saved_advice(f.saved.clone()).unwrap(),
                    |f| {
                        blocked(&f.host.app);
                        h::hide(&mut f.host.app);
                    },
                );
                f.host.settle();
            } else {
                let id = f.prepare();
                h::hide(&mut f.host.app);
                assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
            }
            assert!(h::preview(&f.host.app).is_none());
            f.posts(0);
            assert!(f.advice().is_empty());
            f.preserved();
            ready(&f.host.app);
        }
    }

    #[test]
    fn bh04_late_result_identity_mismatches_are_sticky_unknown_and_never_saved() {
        for corruption in [
            Corruption::Trial,
            Corruption::Run,
            Corruption::OriginalHash,
            Corruption::ReferenceHash,
            Corruption::Generation,
            Corruption::Inactive,
        ] {
            let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
            let id = f.prepare();
            let (run, before) = at_phase(
                &mut f,
                Phase::CompletionSent,
                |f| f.send(id),
                |f| {
                    let run = f.advice()[0].run.id.clone();
                    let before = read_trials(&f.host.app);
                    h::corrupt(&mut f.host.app, corruption);
                    (run, before)
                },
            );
            f.host.settle();
            f.posts(1);
            unknown(&f.host.app);
            let first = h::probe(&f.host.app)
                .first_loss
                .expect("identity loss must be recorded");
            for _ in 0..3 {
                f.host.frame();
                unknown(&f.host.app);
            }
            assert_eq!(
                h::probe(&f.host.app).first_loss.as_deref(),
                Some(first.as_str())
            );
            let runs = f.advice();
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].run.id, run);
            assert!(runs[0].result.is_none());
            assert_eq!(read_trials(&f.host.app), before);
        }
    }

    #[test]
    fn bh05_cancel_before_dispatch_has_notsent_after_transport_has_mayhavebeensent() {
        for started in [false, true] {
            let mut f = AdviceFixture::new(advice_wire::Reply::Pending);
            let id = f.prepare();
            if started {
                f.send(id);
                f.wait_posts(1);
                h::cancel(&mut f.host.app);
            } else {
                at_phase(
                    &mut f,
                    Phase::SendingVerified,
                    |f| f.send(id),
                    |f| {
                        f.posts(0);
                        h::cancel(&mut f.host.app);
                    },
                );
            }
            f.host.settle();
            f.posts(usize::from(started));
            let runs = f.advice();
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].run.state, AdviceRunState::Failed);
            assert_eq!(
                runs[0].run.send,
                if started {
                    SendCertainty::MayHaveBeenSent
                } else {
                    SendCertainty::NotSent
                }
            );
            assert!(runs[0].result.is_none());
            f.preserved();
            ready(&f.host.app);
        }
    }

    #[test]
    fn bh06_terminal_failure_exit_cancel_retry_keeps_exact_result_and_no_new_work() {
        let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
        let id = f.prepare();
        h::install(&mut f.host.app, None, Fault::TerminalSaveOnce);
        f.send(id);
        f.host.settle();
        f.posts(1);
        let before = h::probe(&f.host.app);
        let retained = before
            .retained
            .clone()
            .expect("real save failure must retain AdviceResult");
        assert_eq!(retained.trial, f.saved.trial_id().as_str());
        assert!(!retained.report.is_empty() && !retained.request.is_empty());
        blocked(&f.host.app);
        let output = harness_tests::frame(&f.host.ctx, &mut f.host.app, true);
        assert!(output.viewport_output.values().any(|v| v
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::CancelClose))));
        let mut text = String::new();
        for shape in &output.shapes {
            harness_tests::shape_text(&shape.shape, &mut text);
        }
        assert!(text.contains(&retained.trial) && text.contains(&retained.run));
        let closing = h::probe(&f.host.app);
        h::choose_exit(&mut f.host.app, ExitChoice::Cancel);
        let kept = h::probe(&f.host.app);
        assert_eq!(kept.retained, Some(retained.clone()));
        assert_eq!(kept.generation, closing.generation);
        assert_eq!(kept.cancel_requested, closing.cancel_requested);
        harness_tests::frame(&f.host.ctx, &mut f.host.app, true);
        h::choose_exit(&mut f.host.app, ExitChoice::RetrySave);
        f.host.settle();
        f.posts(1);
        let after = h::probe(&f.host.app);
        assert_eq!(after.analyses, before.analyses);
        assert_eq!(after.decodes, before.decodes);
        assert!(after.retained.is_none());
        let runs = f.advice();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.id.as_str(), retained.run);
        let raw = HistoryReader::new(f.host.app.storage.as_ref().unwrap())
            .read_original(runs[0].run.result.as_ref().unwrap())
            .unwrap();
        assert_eq!(raw, retained.report);
        f.preserved();
    }

    #[test]
    fn bh06_explicit_exit_discard_loses_only_unsaved_advice_and_never_resends() {
        let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
        let id = f.prepare();
        h::install(&mut f.host.app, None, Fault::TerminalSaveOnce);
        f.send(id);
        f.host.settle();
        let retained = h::probe(&f.host.app)
            .retained
            .expect("FIXTURE: pending result");
        let disk = files(&f.host.root.join("data"));
        harness_tests::frame(&f.host.ctx, &mut f.host.app, true);
        h::choose_exit(&mut f.host.app, ExitChoice::Discard);
        assert!(!h::probe(&f.host.app).accepting);
        f.host.settle();
        f.posts(1);
        assert!(h::probe(&f.host.app).retained.is_none());
        assert_eq!(files(&f.host.root.join("data")), disk);
        let runs = f.advice();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.id.as_str(), retained.run);
        assert!(runs[0].result.is_none());
        f.preserved();
    }

    #[test]
    fn bh07_prepare_confirmation_and_pending_block_restore_reservation() {
        let mut f = AdviceFixture::new(advice_wire::Reply::Pending);
        let backup = f.host.root.join("synthetic-advice.zip");
        f.host.app.export_backup_to(&backup).unwrap();
        at_phase(
            &mut f,
            Phase::AdvicePrepare,
            |f| f.host.app.prepare_saved_advice(f.saved.clone()).unwrap(),
            |f| {
                blocked(&f.host.app);
                assert!(f.host.app.prepare_restore_from(backup.clone()).is_err());
            },
        );
        f.host.settle();
        let id = h::preview(&f.host.app).unwrap().id;
        assert!(f.host.app.prepare_restore_from(backup.clone()).is_err());
        f.send(id);
        f.wait_posts(1);
        assert!(f.host.app.prepare_restore_from(backup.clone()).is_err());
        h::cancel(&mut f.host.app);
        f.host.settle();
        ready(&f.host.app);
        // spec.md §R04: an existing trial ID with different content stops the whole import.
        let before_conflict = files(&f.host.root.join("data"));
        let conflict = f.host.app.prepare_restore_from(backup).unwrap_err();
        assert!(
            conflict.contains("Conflict"),
            "wrong old-backup rejection: {conflict}"
        );
        assert_eq!(files(&f.host.root.join("data")), before_conflict);
        ready(&f.host.app);
        let current_backup = f.host.root.join("synthetic-advice-current.zip");
        f.host.app.export_backup_to(&current_backup).unwrap();
        f.host.app.prepare_restore_from(current_backup).unwrap();
        f.host.app.recheck_reserved_restore().unwrap();
        let disk = files(&f.host.root.join("data"));
        assert!(f.host.app.prepare_saved_advice(f.saved.clone()).is_err());
        assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
        assert_eq!(files(&f.host.root.join("data")), disk);
        f.host.app.recheck_reserved_restore().unwrap();
        f.posts(1);
    }

    #[test]
    fn bh08_terminal_writer_excludes_manual_writes_and_committed_result_survives_cancel() {
        for phase in [Phase::TerminalBeforeCommit, Phase::TerminalAfterCommit] {
            let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
            let id = f.prepare();
            at_phase(
                &mut f,
                phase,
                |f| f.send(id),
                |f| {
                    f.posts(1);
                    blocked(&f.host.app);
                    assert!(h::probe(&f.host.app).writer_pending);
                    let candidate = f.host.app.progress.clone();
                    reject(f.host.app.restore(candidate));
                    if matches!(phase, Phase::TerminalAfterCommit) {
                        let run = f.advice();
                        assert_eq!(run[0].run.state, AdviceRunState::Assessed);
                        assert!(run[0].result.is_some());
                        h::cancel(&mut f.host.app);
                    }
                },
            );
            f.host.settle();
            terminal_success(&f);
        }
    }
    #[test]
    fn bh07_connection_generation_overflow_is_sticky_unknown_and_revokes_preview() {
        let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
        let id = f.prepare();
        h::connection_overflow(&mut f.host.app);
        unknown(&f.host.app);
        assert!(h::preview(&f.host.app).is_none());
        assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
        for _ in 0..3 {
            f.host.frame();
            unknown(&f.host.app);
        }
        f.posts(0);
        f.preserved();
    }
    #[test]
    fn bh09_dispatch_spawn_failure_after_verified_sending_persists_same_run_notsent_without_post() {
        let mut f = AdviceFixture::new(advice_wire::Reply::Feedback(advice_wire::ASSESSED));
        let id = f.prepare();
        let before = h::probe(&f.host.app);
        let sending = at_phase_with_fault(
            &mut f,
            Phase::SendingVerified,
            Fault::DispatchSpawnOnce,
            |f| f.send(id),
            |f| {
                f.posts(0);
                assert!(
                    h::probe(&f.host.app).worker,
                    "before dispatch spawn: verified Sending worker is not yet joined"
                );
                blocked(&f.host.app);
                let runs = f.advice();
                assert_eq!(
                    runs.len(),
                    1,
                    "fixture must have genuinely committed Sending"
                );
                assert_eq!(runs[0].run.state, AdviceRunState::Sending);
                assert_eq!(runs[0].run.send, SendCertainty::NotSent);
                assert!(runs[0].result.is_none());
                runs[0].run.clone()
            },
        );
        f.host.settle();
        f.posts(0);
        let stopped = h::probe(&f.host.app);
        assert!(
            !stopped.worker,
            "failed spawn cannot leave an unjoined transport worker"
        );
        assert!(
            stopped.first_loss.is_none(),
            "known local spawn refusal is not missing stop evidence"
        );
        assert!(!h::settings_locked(&f.host.app));
        assert_eq!(stopped.analyses, before.analyses);
        assert_eq!(stopped.decodes, before.decodes);
        let initial = f.advice();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].run.id, sending.id);
        if initial[0].run.state == AdviceRunState::Sending {
            // Only an actual pending terminal save is allowed here; stale Sending alone is not success.
            assert!(
                matches!(f.host.app.observe_restore_runtime().decision(), Decision::Blocked),
                "after dispatch spawn refusal: Sending alone is not a pending NotSent terminal; worker={}, writer_pending={}, first_loss={:?}",
                stopped.worker, stopped.writer_pending, stopped.first_loss
            );
            blocked(&f.host.app);
            h::retry(&mut f.host.app)
                .expect("known NotSent completion must retain a save-only retry");
            f.host.settle();
        }
        f.posts(0);
        let runs = f.advice();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.id, sending.id);
        assert_eq!(runs[0].run.trial, sending.trial);
        assert_eq!(runs[0].run.audio, sending.audio);
        assert_eq!(runs[0].run.reference, sending.reference);
        assert_eq!(runs[0].run.confirmation, sending.confirmation);
        assert_eq!(runs[0].run.started_at, sending.started_at);
        assert_eq!(runs[0].run.state, AdviceRunState::Failed);
        assert_eq!(runs[0].run.send, SendCertainty::NotSent);
        assert!(runs[0].run.ended_at.is_some());
        assert_eq!(
            runs[0].run.failure.as_ref().unwrap().domain,
            wordweave5::audio_history::FailureDomain::Advice
        );
        assert!(runs[0].result.is_none());
        let final_state = h::probe(&f.host.app);
        assert_eq!(final_state.analyses, before.analyses);
        assert_eq!(final_state.decodes, before.decodes);
        assert!(!final_state.worker && !final_state.writer_pending);
        assert!(final_state.first_loss.is_none());
        f.preserved();
        ready(&f.host.app);
        assert!(f.host.app.send_saved_advice(id, &f.saved).is_err());
        f.posts(0);
    }
}
