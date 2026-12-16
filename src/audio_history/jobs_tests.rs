//! Independent W orchestration checks against real Storage, writer, and reader.
// Registration: #[cfg(test)] #[path = "jobs_tests.rs"] mod jobs_tests; in jobs.rs.
// Proposed public signatures are in contract.md. The cfg(test) callbacks below
// only select IDs/quota or inject faults into real operations; no success stubs.
// Additional crate-only budget signature:
// HistoryWorker::check_work_budget(&mut self, additional: u64, future_entries: usize)
//     -> Result<(), HistoryError>;
// L verifies the saved format/byte count before invoking this inventory check.

use super::*;
use crate::store::{
    Progress, ProgressCheckpoint, ProgressFaultError, ProgressHistoryHead, Storage,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

const REFERENCE: &str = "Keep the original.\n固定された参照文";
const CAPTURE_JSON: &[u8] = br#"{"device":null,"distance":null,"gain":null,"environment":null}"#;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkerPoint {
    BeforeReadback,
    AfterReadback,
    BeforeResolutionRecheck,
}

#[derive(Default)]
struct TestHooks {
    quota: Option<HistoryQuota>,
    next_id: Option<u64>,
    now: Option<RecordedAt>,
    fail_history: Option<HistoryCheckpoint>,
    fail_progress: Option<ProgressCheckpoint>,
    fail_worker: Option<WorkerPoint>,
    on_progress: Option<Box<dyn FnMut(ProgressCheckpoint)>>,
    on_worker: Option<Box<dyn FnMut(WorkerPoint)>>,
    seen_history: Vec<HistoryCheckpoint>,
    seen_progress: Vec<ProgressCheckpoint>,
    seen_worker: Vec<WorkerPoint>,
}
thread_local! { static TEST_HOOKS: std::cell::RefCell<Option<TestHooks>> = const { std::cell::RefCell::new(None) }; }
pub(super) fn test_quota() -> Option<HistoryQuota> {
    TEST_HOOKS.with(|slot| slot.borrow().as_ref().and_then(|s| s.quota))
}
pub(super) fn test_ids() -> Option<(TrialId, OperationId)> {
    TEST_HOOKS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let n = slot.as_mut()?.next_id.as_mut()?;
        let result = (trial_id(*n), operation_id(*n));
        *n += 1;
        Some(result)
    })
}
pub(super) fn test_now() -> Option<RecordedAt> {
    TEST_HOOKS.with(|slot| slot.borrow().as_ref().and_then(|s| s.now))
}
pub(super) fn history_checkpoint(point: HistoryCheckpoint) -> Result<(), HistoryError> {
    TEST_HOOKS.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.seen_history.push(point);
            if s.fail_history == Some(point) {
                return Err(HistoryError {
                    kind: HistoryErrorKind::Io,
                });
            }
        }
        Ok(())
    })
}
pub(super) fn progress_checkpoint(point: ProgressCheckpoint) -> Result<(), ProgressFaultError> {
    TEST_HOOKS.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.seen_progress.push(point);
            if let Some(callback) = &mut s.on_progress {
                callback(point);
            }
            if s.fail_progress == Some(point) {
                return Err(ProgressFaultError::Io);
            }
        }
        Ok(())
    })
}
pub(super) fn worker_checkpoint(point: WorkerPoint) -> Result<(), HistoryError> {
    TEST_HOOKS.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.seen_worker.push(point);
            if let Some(callback) = &mut s.on_worker {
                callback(point);
            }
            if s.fail_worker == Some(point) {
                return Err(HistoryError {
                    kind: HistoryErrorKind::Io,
                });
            }
        }
        Ok(())
    })
}
fn hooked<T>(hooks: TestHooks, body: impl FnOnce() -> T) -> (T, TestHooks) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_HOOKS.with(|s| {
                s.borrow_mut().take();
            });
        }
    }
    TEST_HOOKS.with(|s| {
        assert!(s.borrow().is_none());
        *s.borrow_mut() = Some(hooks);
    });
    let reset = Reset;
    let result = body();
    let hooks = TEST_HOOKS.with(|s| s.borrow_mut().take().unwrap());
    drop(reset);
    (result, hooks)
}

struct Temp {
    root: PathBuf,
}
impl Temp {
    fn new() -> Self {
        let suffix = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ww5-w-author-{}-{tick}-{suffix}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self { root }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        // This freshly created root never contains links or real user data.
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn trial_id(n: u64) -> TrialId {
    TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn operation_id(n: u64) -> OperationId {
    OperationId::parse(&format!("22222222-2222-4222-8222-{n:012x}")).unwrap()
}
fn run_id(n: u64) -> RunId {
    RunId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
}
fn now() -> RecordedAt {
    RecordedAt {
        utc_millis: 1_700_000_000_000,
        offset_minutes: 540,
    }
}
fn digest(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&crate::assets::sha256(bytes).unwrap()).unwrap()
}
fn pcm_wav(sample: i16) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(38u32.to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(sample.to_le_bytes());
    bytes
}
fn draft(sample: i16) -> SaveDraft {
    draft_with_claim(sample, PracticeClaim::Reference)
}
fn draft_with_claim(sample: i16, claim: PracticeClaim) -> SaveDraft {
    SaveDraft::new(
        qwen_audio::AudioInput::parse(pcm_wav(sample)).unwrap(),
        DraftMetadata {
            source: SourceTag {
                host: "wordweave5".into(),
                id: "synthetic-lesson".into(),
                version: digest(b"lesson-v1").as_str().into(),
            },
            reference: REFERENCE.into(),
            origin: Origin::CapturedWav,
            warnings: vec![CaptureWarning::PartialRecording],
            capture: CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: digest(CAPTURE_JSON),
            },
            claim,
        },
    )
    .unwrap()
}
fn storage(temp: &Temp) -> Storage {
    let storage = Storage::at(temp.root.join("host")).unwrap();
    let mut progress = Progress::default();
    progress
        .japanese_drafts
        .insert("keep".into(), "既存下書き".into());
    progress.study_seconds.insert("2026-12-15".into(), 31);
    storage.save_progress(&progress).unwrap();
    storage
}
fn committed(report: PersistReport) -> SavedTrial {
    assert!(!report.cleanup_warning);
    match report.outcome {
        PersistOutcome::Committed(saved) => saved,
        _ => panic!("expected verified commit"),
    }
}
fn view(storage: &Storage) -> HistoryView {
    let current = ProgressHistoryHead.read_current(storage).unwrap();
    let reader = HistoryReader::new(storage);
    if let Some(root) = &current {
        reader.verify_closure(root).unwrap();
    }
    let view = reader.read_snapshot(current.as_ref());
    assert!(view.diagnostics.is_empty());
    view
}
fn only_trial(storage: &Storage) -> TrialRevision {
    let view = view(storage);
    assert_eq!(view.trials.len(), 1);
    assert!(view.trials[0].diagnostics.is_empty());
    view.trials[0].document.clone()
}
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            assert!(!kind.is_symlink());
            if kind.is_dir() {
                walk(base, &path, out);
            } else if entry.file_name() != "app.lock" {
                out.insert(
                    path.strip_prefix(base).unwrap().into(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn wj02_saved_input_is_readable_after_real_store_reopen_and_keeps_progress() {
    let temp = Temp::new();
    let store = storage(&temp);
    let before = store.read_progress().unwrap();
    let (saved, _) = hooked(
        TestHooks {
            next_id: Some(10),
            now: Some(now()),
            ..Default::default()
        },
        || {
            let mut worker = HistoryWorker::for_store(&store).unwrap();
            let attempt = worker.freeze(draft(1234)).unwrap();
            assert_eq!(attempt.operation(), &operation_id(10));
            committed(worker.persist(&attempt, &AtomicBool::new(false)))
        },
    );
    let id = saved.trial_id().clone();
    drop(saved);
    drop(store);
    let reopened = Storage::at(temp.root.join("host")).unwrap();
    let trial = only_trial(&reopened);
    assert_eq!(trial.id, id);
    assert_eq!(trial.created_at, now());
    assert_eq!(trial.input.reference.text, REFERENCE);
    assert_eq!(trial.input.reference.sha256, digest(REFERENCE.as_bytes()));
    assert_eq!(trial.input.audio.original.sha256, digest(&pcm_wav(1234)));
    assert_eq!(
        trial.input.audio.warnings,
        [CaptureWarning::PartialRecording]
    );
    assert_eq!(trial.input.audio.origin, Origin::CapturedWav);
    assert_eq!(trial.claim, PracticeClaim::Reference);
    assert!(trial.input.goal.is_none());
    assert_eq!(
        HistoryReader::new(&reopened)
            .read_original(&trial.input.audio.original)
            .unwrap(),
        pcm_wav(1234)
    );
    let mut after = reopened.read_progress().unwrap();
    after.audio_history = None;
    assert_eq!(
        serde_json::to_value(after).unwrap(),
        serde_json::to_value(before).unwrap()
    );
}

#[test]
fn wj02_publication_failures_retry_the_same_operation_without_duplicate_trials() {
    for point in [
        HistoryCheckpoint::BeforeIntent,
        HistoryCheckpoint::AfterIntent,
        HistoryCheckpoint::BeforeObject { index: 0 },
        HistoryCheckpoint::AfterObject { index: 0 },
        HistoryCheckpoint::BeforeClosure,
        HistoryCheckpoint::AfterClosure,
    ] {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let attempt = worker.freeze(draft(1234)).unwrap();
        let op = attempt.operation().clone();
        let hash = attempt.request_hash().clone();
        let (failed, hooks) = hooked(
            TestHooks {
                fail_history: Some(point),
                ..Default::default()
            },
            || worker.persist(&attempt, &AtomicBool::new(false)),
        );
        assert!(hooks.seen_history.contains(&point));
        assert!(matches!(failed.outcome, PersistOutcome::Failed(_)));
        assert!(ProgressHistoryHead.read_current(&store).unwrap().is_none());
        let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(attempt.operation(), &op);
        assert_eq!(attempt.request_hash(), &hash);
        let again = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(saved.trial_id(), again.trial_id());
        let final_view = view(&store);
        assert_eq!(final_view.trials.len(), 1);
        assert_eq!(final_view.root.unwrap().receipts.len(), 1);
    }
}

#[test]
fn wj02_finish_failure_preserves_commit_and_same_attempt_is_safe_to_retry() {
    for point in [
        HistoryCheckpoint::BeforeFinish,
        HistoryCheckpoint::AfterFinish,
    ] {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let attempt = worker.freeze(draft(1)).unwrap();
        let (report, hooks) = hooked(
            TestHooks {
                fail_history: Some(point),
                ..Default::default()
            },
            || worker.persist(&attempt, &AtomicBool::new(false)),
        );
        assert!(hooks.seen_history.contains(&point));
        assert!(report.cleanup_warning);
        assert!(matches!(report.outcome, PersistOutcome::Committed(_)));
        let trial = only_trial(&store);
        let retry = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(retry.trial_id(), &trial.id);
        assert_eq!(only_trial(&store), trial);
    }
}

#[test]
fn wj02_readback_failure_is_unconfirmed_then_reconciles_same_receipt() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let attempt = worker.freeze(draft(2)).unwrap();
    let (report, hooks) = hooked(
        TestHooks {
            fail_worker: Some(WorkerPoint::BeforeReadback),
            ..Default::default()
        },
        || worker.persist(&attempt, &AtomicBool::new(false)),
    );
    assert!(hooks.seen_worker.contains(&WorkerPoint::BeforeReadback));
    assert!(matches!(report.outcome, PersistOutcome::Unconfirmed(_)));
    assert!(
        ProgressHistoryHead.read_current(&store).unwrap().is_some(),
        "real commit preceded failed readback"
    );
    let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
    assert_eq!(only_trial(&store).id, *saved.trial_id());
    assert_eq!(view(&store).root.unwrap().receipts.len(), 1);
}

#[test]
fn wj02_cancel_before_pointer_and_after_pointer_have_different_commit_outcomes() {
    for before in [true, false] {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let attempt = worker.freeze(draft(3)).unwrap();
        let token = Arc::new(AtomicBool::new(false));
        let signal = token.clone();
        let point = if before {
            ProgressCheckpoint::BeforePointer
        } else {
            ProgressCheckpoint::AfterPointer
        };
        let (report, hooks) = hooked(
            TestHooks {
                on_progress: Some(Box::new(move |p| {
                    if p == point {
                        signal.store(true, Ordering::Release);
                    }
                })),
                ..Default::default()
            },
            || worker.persist(&attempt, &token),
        );
        assert!(hooks.seen_progress.contains(&point));
        if before {
            assert!(matches!(
                report.outcome,
                PersistOutcome::CancelledBeforeCommit
            ));
            assert!(ProgressHistoryHead.read_current(&store).unwrap().is_none());
            committed(worker.persist(&attempt, &AtomicBool::new(false)));
        } else {
            assert!(matches!(report.outcome, PersistOutcome::Committed(_)));
            assert!(ProgressHistoryHead.read_current(&store).unwrap().is_some());
        }
        assert_eq!(view(&store).trials.len(), 1);
        assert_eq!(view(&store).root.unwrap().receipts.len(), 1);
    }
}

#[test]
fn wj02_worker_and_host_each_keep_the_original_storage_lock_alive() {
    for drop_host in [true, false] {
        let temp = Temp::new();
        let store = storage(&temp);
        let worker = HistoryWorker::for_store(&store).unwrap();
        let path = store.dir.clone();
        if drop_host {
            drop(store);
            assert!(Storage::at(path.clone()).is_err());
            drop(worker);
        } else {
            drop(worker);
            assert!(Storage::at(path.clone()).is_err());
            drop(store);
        }
        assert!(Storage::at(path).is_ok());
    }
}

#[test]
fn wj02_duplicate_confirmation_creates_new_operation_and_cannot_be_reused_after_head_change() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = worker.freeze(draft(4)).unwrap();
    committed(worker.persist(&first, &AtomicBool::new(false)));
    let duplicate = worker.freeze(draft(4)).unwrap();
    let before = tree(&store.dir);
    let prompt = match worker.persist(&duplicate, &AtomicBool::new(false)).outcome {
        PersistOutcome::NeedsDuplicateConfirmation(prompt) => prompt,
        _ => panic!("duplicate must require confirmation"),
    };
    assert_eq!(
        tree(&store.dir),
        before,
        "duplicate prompt must not publish an intent"
    );
    let confirmed = worker
        .confirm_duplicate(&duplicate, &prompt, now())
        .unwrap();
    assert_ne!(confirmed.operation(), duplicate.operation());
    committed(worker.persist(&confirmed, &AtomicBool::new(false)));
    assert_eq!(view(&store).trials.len(), 2);
    let before_reuse = tree(&store.dir);
    assert!(worker
        .confirm_duplicate(&duplicate, &prompt, now())
        .is_err());
    assert_eq!(tree(&store.dir), before_reuse);
}

#[test]
fn wj02_quota_preview_does_not_prepare_and_work_inventory_counts_open_empty_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let before = tree(&store.dir);
    let base = worker.quota().unwrap();
    assert_eq!(
        tree(&store.dir),
        before,
        "read-only estimate must not create intent or objects"
    );
    let work = store.dir.join("audio-history/work/decoder-one");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("residual.bin"), b"1234567").unwrap();
    let empty = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(1)
        .open(work.join("input.3gp"))
        .unwrap();
    let ledger = worker.quota().unwrap();
    assert_eq!(ledger.retained_bytes, base.retained_bytes + 7);
    assert_eq!(ledger.residual_bytes, base.residual_bytes + 7);
    assert_eq!(empty.metadata().unwrap().len(), 0);
    assert!(
        worker.check_work_budget(1, 0).is_ok(),
        "open empty D copy is readable for inventory"
    );
    drop(empty);
}

#[test]
fn wj01b_work_and_total_budget_boundaries_count_residual_once_and_never_write() {
    let temp = Temp::new();
    let store = storage(&temp);
    let work = store.dir.join("audio-history/work/leftover");
    fs::create_dir_all(&work).unwrap();
    let file = fs::File::create(work.join("residual.bin")).unwrap();
    file.set_len(64 * 1024 * 1024 - 1).unwrap();
    drop(file);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    assert!(worker.check_work_budget(1, 0).is_ok());
    assert!(worker.check_work_budget(2, 0).is_err());
    assert_eq!(
        fs::metadata(work.join("residual.bin")).unwrap().len(),
        64 * 1024 * 1024 - 1
    );
    fs::OpenOptions::new()
        .write(true)
        .open(work.join("residual.bin"))
        .unwrap()
        .set_len(7)
        .unwrap();
    let retained = worker.quota().unwrap().retained_bytes;
    let (_, _) = hooked(
        TestHooks {
            quota: Some(HistoryQuota {
                limit_bytes: retained + 1,
            }),
            ..Default::default()
        },
        || {
            assert!(worker.check_work_budget(1, 0).is_ok());
            assert!(worker.check_work_budget(2, 0).is_err());
            assert!(worker.check_work_budget(u64::MAX, 0).is_err());
        },
    );
}

#[test]
fn wj02_exact_quota_accepts_and_one_less_rejects_before_intent() {
    let calibration = Temp::new();
    let store = storage(&calibration);
    let (_, _) = hooked(
        TestHooks {
            next_id: Some(80),
            now: Some(now()),
            fail_history: Some(HistoryCheckpoint::AfterIntent),
            ..Default::default()
        },
        || {
            let mut worker = HistoryWorker::for_store(&store).unwrap();
            let attempt = worker.freeze(draft(8)).unwrap();
            assert!(matches!(
                worker.persist(&attempt, &AtomicBool::new(false)).outcome,
                PersistOutcome::Failed(_)
            ));
        },
    );
    let intent = fs::read(store.dir.join(format!(
        "audio-history/recovery/{}.json",
        operation_id(80).as_str()
    )))
    .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&intent).unwrap();
    let planned: u64 = json["planned_objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["bytes"].as_u64().unwrap())
        .sum();
    let required = planned + intent.len() as u64; // Exact frozen objects plus retained intent, not quota_plan's answer.
    for shortage in [0, 1] {
        let temp = Temp::new();
        let store = storage(&temp);
        let before = tree(&store.dir);
        let (_, _) = hooked(
            TestHooks {
                quota: Some(HistoryQuota {
                    limit_bytes: required - shortage,
                }),
                next_id: Some(80),
                now: Some(now()),
                ..Default::default()
            },
            || {
                let mut worker = HistoryWorker::for_store(&store).unwrap();
                let attempt = worker.freeze(draft(8)).unwrap();
                let report = worker.persist(&attempt, &AtomicBool::new(false));
                if shortage == 0 {
                    committed(report);
                    assert_eq!(view(&store).trials.len(), 1);
                } else {
                    assert!(matches!(
                        report.outcome,
                        PersistOutcome::Failed(HistoryError {
                            kind: HistoryErrorKind::QuotaExceeded
                        })
                    ));
                    assert_eq!(tree(&store.dir), before);
                }
            },
        );
    }
}

#[test]
fn wj02_eighty_percent_warning_is_exact_and_inventory_remains_read_only() {
    let temp = Temp::new();
    let store = storage(&temp);
    let work = store.dir.join("audio-history/work");
    fs::create_dir_all(&work).unwrap();
    let path = work.join("retained");
    fs::write(&path, vec![0; 799]).unwrap();
    let (_, _) = hooked(
        TestHooks {
            quota: Some(HistoryQuota { limit_bytes: 1000 }),
            ..Default::default()
        },
        || {
            let mut worker = HistoryWorker::for_store(&store).unwrap();
            assert!(!worker.quota().unwrap().warning);
            fs::write(&path, vec![0; 800]).unwrap();
            let before = tree(&store.dir);
            assert!(worker.quota().unwrap().warning);
            assert_eq!(tree(&store.dir), before);
        },
    );
}

#[test]
fn wj02_latest_progress_changes_survive_commit_of_an_earlier_frozen_attempt() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let attempt = worker.freeze(draft(9)).unwrap();
    let mut latest = store.read_progress().unwrap();
    latest
        .japanese_drafts
        .insert("new".into(), "保存直前の入力".into());
    latest.study_seconds.insert("2026-12-15".into(), 95);
    store.save_progress(&latest).unwrap();
    committed(worker.persist(&attempt, &AtomicBool::new(false)));
    let mut actual = store.read_progress().unwrap();
    actual.audio_history = None;
    assert_eq!(
        serde_json::to_value(actual).unwrap(),
        serde_json::to_value(latest).unwrap()
    );
}

fn running(trial: &TrialRevision, n: u64) -> AnalysisRun {
    AnalysisRun {
        schema_version: 1,
        id: run_id(n),
        trial: trial.id.clone(),
        audio: trial.input.audio.original.sha256.clone(),
        pcm: digest(&1234i16.to_le_bytes()),
        decoder: DecoderIdentity {
            name: "synthetic-pcm".into(),
            version: "1".into(),
            binary_sha256: None,
        },
        profile: acoustic_analysis::AnalysisProfile::v1(),
        state: AnalysisRunState::Running,
        started_at: now(),
        ended_at: None,
        result: None,
        failure: None,
    }
}
fn target(storage: &Storage, id: &TrialId) -> TrialTarget {
    let root = view(storage).root.unwrap();
    TrialTarget {
        id: id.clone(),
        expected: root.trials.get(id).unwrap().document.clone(),
    }
}
fn seed_running(storage: &Storage, worker: &mut HistoryWorker, n: u64) -> AnalysisRun {
    if view(storage).trials.is_empty() {
        let create = worker.freeze(draft(1234)).unwrap();
        committed(worker.persist(&create, &AtomicBool::new(false)));
    }
    let trial = only_trial(storage);
    let run = running(&trial, n);
    let attempt = worker
        .freeze_mutation(
            HistoryMutation::AddAnalysisRun {
                target: target(storage, &trial.id),
                run: run.clone(),
            },
            vec![],
        )
        .unwrap();
    committed(worker.persist(&attempt, &AtomicBool::new(false)));
    run
}
fn read_run(storage: &Storage, run: &RunId) -> AnalysisRun {
    HistoryReader::new(storage)
        .read_analysis(&only_trial(storage), run)
        .unwrap()
        .run
}

#[test]
fn wj05a_explicit_interrupted_resolution_keeps_run_identity_and_retries_only_save() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let original = seed_running(&store, &mut worker, 1);
    let plan = worker
        .inspect_interrupted(&original.trial, &original.id)
        .unwrap();
    assert!(plan.candidates().is_empty());
    let ended = RecordedAt {
        utc_millis: now().utc_millis + 100,
        ..now()
    };
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, ended)
        .unwrap();
    let (failed, hooks) = hooked(
        TestHooks {
            fail_history: Some(HistoryCheckpoint::BeforeClosure),
            ..Default::default()
        },
        || {
            worker.resolve_interrupted(
                &original.trial,
                &original.id,
                &resolution,
                &AtomicBool::new(false),
            )
        },
    );
    assert!(hooks
        .seen_history
        .contains(&HistoryCheckpoint::BeforeClosure));
    assert!(matches!(failed.outcome, PersistOutcome::Failed(_)));
    assert_eq!(read_run(&store, &original.id), original);
    committed(worker.resolve_interrupted(
        &original.trial,
        &original.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    let mut expected = original.clone();
    expected.state = AnalysisRunState::Interrupted;
    expected.ended_at = Some(ended);
    expected.failure = Some(FailureCode {
        domain: FailureDomain::Analysis,
        code: "interrupted".into(),
    });
    assert_eq!(read_run(&store, &original.id), expected);
    assert_eq!(
        HistoryReader::new(&store)
            .read_original(&only_trial(&store).input.audio.original)
            .unwrap(),
        pcm_wav(1234)
    );
    let before = tree(&store.dir);
    committed(worker.resolve_interrupted(
        &original.trial,
        &original.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    assert_eq!(tree(&store.dir), before);
}

#[test]
fn wj05a_keep_pending_has_no_storage_effect_and_stale_confirmation_is_rejected() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = seed_running(&store, &mut worker, 1);
    let plan = worker.inspect_interrupted(&first.trial, &first.id).unwrap();
    let hold = worker
        .confirm_interrupted(plan, InterruptedChoice::KeepPending, now())
        .unwrap();
    let before = tree(&store.dir);
    assert!(matches!(
        worker
            .resolve_interrupted(&first.trial, &first.id, &hold, &AtomicBool::new(false))
            .outcome,
        PersistOutcome::CancelledBeforeCommit
    ));
    assert_eq!(tree(&store.dir), before);
    let plan = worker.inspect_interrupted(&first.trial, &first.id).unwrap();
    let old = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, now())
        .unwrap();
    seed_running(&store, &mut worker, 2);
    let before_reject = tree(&store.dir);
    assert!(matches!(
        worker
            .resolve_interrupted(&first.trial, &first.id, &old, &AtomicBool::new(false))
            .outcome,
        PersistOutcome::Failed(_)
    ));
    assert_eq!(tree(&store.dir), before_reject);
    assert_eq!(read_run(&store, &first.id), first);
}

#[test]
fn wj05a_all_running_runs_must_be_resolved_before_existing_trash_writer_allows_move() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = seed_running(&store, &mut worker, 1);
    let second = seed_running(&store, &mut worker, 2);
    let old_target = target(&store, &first.trial);
    for (run, last) in [(&first, false), (&second, true)] {
        let plan = worker.inspect_interrupted(&run.trial, &run.id).unwrap();
        let resolution = worker
            .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, now())
            .unwrap();
        committed(worker.resolve_interrupted(
            &run.trial,
            &run.id,
            &resolution,
            &AtomicBool::new(false),
        ));
        let move_attempt = worker
            .freeze_mutation(
                HistoryMutation::SetTrash {
                    target: target(&store, &run.trial),
                    trashed_at: Some(now()),
                },
                vec![],
            )
            .unwrap();
        let report = worker.persist(&move_attempt, &AtomicBool::new(false));
        if last {
            committed(report);
            assert!(only_trial(&store).trashed_at.is_some());
        } else {
            assert!(matches!(
                report.outcome,
                PersistOutcome::Failed(HistoryError {
                    kind: HistoryErrorKind::Busy
                })
            ));
            assert!(only_trial(&store).trashed_at.is_none());
        }
    }
    let stale = worker
        .freeze_mutation(
            HistoryMutation::SetTrash {
                target: old_target,
                trashed_at: None,
            },
            vec![],
        )
        .unwrap();
    let before = tree(&store.dir);
    assert!(matches!(
        worker.persist(&stale, &AtomicBool::new(false)).outcome,
        PersistOutcome::Failed(_)
    ));
    assert_eq!(tree(&store.dir), before);
}

#[test]
fn wj05a_recovery_candidate_on_second_page_prevents_accidental_interrupted_overwrite() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let original = seed_running(&store, &mut worker, 1);
    let base = ProgressHistoryHead.read_current(&store).unwrap();
    let current = only_trial(&store);
    for n in 1..=32 {
        let bytes = pcm_wav(100 + n as i16);
        let mut input = current.input.clone();
        input.audio.original = BlobRef {
            sha256: digest(&bytes),
            bytes: bytes.len() as u64,
        };
        let request = FrozenHistoryRequest::new(
            HistoryMutation::CreateTrial {
                id: trial_id(900 + n),
                created_at: now(),
                input,
                claim: PracticeClaim::Reference,
                duplicate: None,
            },
            vec![Arc::from(bytes)],
        )
        .unwrap();
        let mut writer =
            HistoryWriter::new(&mut store, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        assert!(matches!(
            writer
                .prepare(operation_id(n), base.as_ref(), &request)
                .unwrap(),
            PrepareOutcome::Ready(_)
        ));
    }
    let mut terminal = original.clone();
    terminal.state = AnalysisRunState::Failed;
    terminal.ended_at = Some(now());
    terminal.failure = Some(FailureCode {
        domain: FailureDomain::Analysis,
        code: "fixture_failure".into(),
    });
    let request = FrozenHistoryRequest::new(
        HistoryMutation::AddAnalysisRun {
            target: target(&store, &original.trial),
            run: terminal.clone(),
        },
        vec![],
    )
    .unwrap();
    {
        let mut writer =
            HistoryWriter::new(&mut store, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        let prepared = match writer
            .prepare(operation_id(1000), base.as_ref(), &request)
            .unwrap()
        {
            PrepareOutcome::Ready(p) => p,
            _ => panic!("fixture terminal intent"),
        };
        assert!(matches!(
            writer.publish(&prepared).unwrap(),
            PublishOutcome::Published(_)
        ));
    }
    let first = worker.recover_page(None).unwrap();
    assert_eq!(first.candidates.len(), 32);
    assert!(first.diagnostics.is_empty());
    let second = worker.recover_page(first.next_after.as_ref()).unwrap();
    assert!(second
        .candidates
        .iter()
        .any(|c| c.operation == operation_id(1000)));
    let plan = worker
        .inspect_interrupted(&original.trial, &original.id)
        .unwrap();
    assert!(plan
        .candidates()
        .iter()
        .any(|c| c.operation == operation_id(1000)));
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::Recover(operation_id(1000)), now())
        .unwrap();
    committed(worker.resolve_interrupted(
        &original.trial,
        &original.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    assert_eq!(
        read_run(&store, &original.id),
        terminal,
        "saved terminal wins; do not append Interrupted"
    );
    assert_eq!(
        view(&store).trials.len(),
        1,
        "unrelated pending originals were not auto-associated"
    );
}

#[test]
fn wj01b_empty_copy_counts_entries_once_and_checks_future_entries_without_writing() {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = Temp::new();
    let store = storage(&temp);
    let directory = store.dir.join("audio-history/work/one");
    fs::create_dir_all(&directory).unwrap();
    let handle = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(1)
        .open(directory.join("input.3gp"))
        .unwrap();
    let worker = HistoryWorker::for_store(&store).unwrap();
    // inventory counts work/, one/, input.3gp: 3 entries, zero bytes.
    let before = tree(&store.dir);
    assert!(worker.check_work_budget(0, 100_000 - 3).is_ok());
    assert!(worker.check_work_budget(0, 100_000 - 2).is_err());
    assert!(worker.check_work_budget(0, usize::MAX).is_err());
    assert_eq!(tree(&store.dir), before);
    assert_eq!(handle.metadata().unwrap().len(), 0);
}

#[test]
fn wj01b_real_decoder_authorization_can_inventory_the_open_copy_and_preserves_residual() {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tools/qwen-audio/tests/fixtures/formats/tone.3gp"
    ));
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let work = store.dir.join("audio-history/work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("retained.bin"), b"previous residual").unwrap();
    let retained = worker.quota().unwrap().retained_bytes;
    let mut calls = 0;
    let (result, stopped, warning) = qwen_audio::AudioInput::decode_observed(
        source.to_vec(),
        &tokio_util::sync::CancellationToken::new(),
        std::time::Instant::now() + std::time::Duration::from_secs(15),
        &work,
        64 * 1024 * 1024,
        &mut |additional| {
            calls += 1;
            assert_eq!(additional, source.len() as u64);
            assert_eq!(
                worker.quota().unwrap().retained_bytes,
                retained,
                "created but empty copy adds no bytes"
            );
            worker.check_work_budget(additional, 0).unwrap();
            true
        },
    );
    assert!(result.is_ok());
    assert!(stopped && !warning);
    assert_eq!(calls, 1);
    assert_eq!(
        fs::read(work.join("retained.bin")).unwrap(),
        b"previous residual"
    );
    assert_eq!(fs::read_dir(work).unwrap().count(), 1);
    assert_eq!(worker.quota().unwrap().retained_bytes, retained);
}

#[test]
fn wj05a_new_candidate_after_confirmation_is_rejected_without_losing_either_intent() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let original = seed_running(&store, &mut worker, 1);
    let plan = worker
        .inspect_interrupted(&original.trial, &original.id)
        .unwrap();
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, now())
        .unwrap();
    let mut competing = original.clone();
    competing.state = AnalysisRunState::Failed;
    competing.ended_at = Some(now());
    competing.failure = Some(FailureCode {
        domain: FailureDomain::Analysis,
        code: "fixture_failure".into(),
    });
    let request = FrozenHistoryRequest::new(
        HistoryMutation::AddAnalysisRun {
            target: target(&store, &original.trial),
            run: competing,
        },
        vec![],
    )
    .unwrap();
    let base = ProgressHistoryHead.read_current(&store).unwrap();
    {
        let mut writer =
            HistoryWriter::new(&mut store, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        let prepared = match writer
            .prepare(operation_id(4000), base.as_ref(), &request)
            .unwrap()
        {
            PrepareOutcome::Ready(p) => p,
            _ => panic!("fixture prepares competing terminal"),
        };
        assert!(matches!(
            writer.publish(&prepared).unwrap(),
            PublishOutcome::Published(_)
        ));
    }
    let before = tree(&store.dir);
    assert!(matches!(
        worker
            .resolve_interrupted(
                &original.trial,
                &original.id,
                &resolution,
                &AtomicBool::new(false)
            )
            .outcome,
        PersistOutcome::Failed(_)
    ));
    assert_eq!(tree(&store.dir), before);
    assert_eq!(read_run(&store, &original.id), original);
}

#[test]
fn wj05a_damaged_unrelated_intent_is_not_ignored_when_inspecting_interruption() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let original = seed_running(&store, &mut worker, 1);
    let recovery = store.dir.join("audio-history/recovery");
    fs::create_dir_all(&recovery).unwrap();
    fs::write(
        recovery.join(format!("{}.json", operation_id(5000).as_str())),
        b"{broken synthetic intent",
    )
    .unwrap();
    let before = tree(&store.dir);
    assert!(worker
        .inspect_interrupted(&original.trial, &original.id)
        .is_err());
    assert_eq!(tree(&store.dir), before);
    assert_eq!(read_run(&store, &original.id), original);
}

#[test]
fn wj02_explicit_practice_timestamps_and_offset_are_preserved_separately_from_save_time() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let performed = RecordedAt {
        utc_millis: now().utc_millis - 10_000,
        offset_minutes: -300,
    };
    let claim = PracticeClaim::Practice {
        performed_at: performed,
        self_speaker_confirmed_at: now(),
        time_confirmed_at: now(),
        duplicate_confirmed: false,
    };
    let (_, _) = hooked(
        TestHooks {
            now: Some(now()),
            ..Default::default()
        },
        || {
            let attempt = worker.freeze(draft_with_claim(13, claim.clone())).unwrap();
            committed(worker.persist(&attempt, &AtomicBool::new(false)));
        },
    );
    let trial = only_trial(&store);
    assert_eq!(trial.created_at, now());
    assert_eq!(trial.claim, claim);
    assert_ne!(performed, trial.created_at);
}

#[test]
fn wj02_original_only_recovery_requires_explicit_same_operation_and_survives_reopen() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let attempt = worker.freeze(draft(14)).unwrap();
    let operation = attempt.operation().clone();
    let request = attempt.request_hash().clone();
    let (report, hooks) = hooked(
        TestHooks {
            fail_history: Some(HistoryCheckpoint::AfterObject { index: 0 }),
            ..Default::default()
        },
        || worker.persist(&attempt, &AtomicBool::new(false)),
    );
    assert!(hooks
        .seen_history
        .contains(&HistoryCheckpoint::AfterObject { index: 0 }));
    assert!(matches!(report.outcome, PersistOutcome::Failed(_)));
    let original = BlobRef {
        sha256: digest(&pcm_wav(14)),
        bytes: pcm_wav(14).len() as u64,
    };
    assert_eq!(
        HistoryReader::new(&store).read_original(&original).unwrap(),
        pcm_wav(14)
    );
    assert!(ProgressHistoryHead.read_current(&store).unwrap().is_none());
    drop(attempt);
    drop(worker);
    drop(store);
    let reopened = Storage::at(temp.root.join("host")).unwrap();
    let before = tree(&reopened.dir);
    let mut worker = HistoryWorker::for_store(&reopened).unwrap();
    let page = worker.recover_page(None).unwrap();
    assert!(page.diagnostics.is_empty());
    let candidate = page
        .candidates
        .iter()
        .find(|c| c.operation == operation)
        .expect("retained original has recovery candidate");
    assert_eq!(candidate.state, RecoveryState::AssociationReady);
    assert_eq!(
        tree(&reopened.dir),
        before,
        "enumeration never associates automatically"
    );
    let recovered = worker.recovery_attempt(&operation, vec![]).unwrap();
    assert_eq!(recovered.operation(), &operation);
    assert_eq!(recovered.request_hash(), &request);
    committed(worker.persist(&recovered, &AtomicBool::new(false)));
    assert_eq!(only_trial(&reopened).input.audio.original, original);
    assert_eq!(view(&reopened).root.unwrap().receipts.len(), 1);
}

fn bytes_below(snapshot: &BTreeMap<PathBuf, Vec<u8>>, directory: &str) -> u64 {
    snapshot
        .iter()
        .filter(|(path, _)| path.starts_with(Path::new(directory)))
        .map(|(_, bytes)| bytes.len() as u64)
        .sum()
}

#[test]
fn wj02_estimate_is_read_only_and_matches_actual_new_bytes_including_confirmed_duplicate() {
    for duplicate in [false, true] {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        if duplicate {
            let first = worker.freeze(draft(21)).unwrap();
            committed(worker.persist(&first, &AtomicBool::new(false)));
        }
        let pending = worker.freeze(draft(21)).unwrap();
        let before_prompt = tree(&store.dir);
        let attempt = if duplicate {
            assert!(
                worker.estimate(&pending).unwrap().is_none(),
                "unconfirmed duplicate has no concrete estimate"
            );
            assert_eq!(tree(&store.dir), before_prompt);
            let prompt = match worker.persist(&pending, &AtomicBool::new(false)).outcome {
                PersistOutcome::NeedsDuplicateConfirmation(p) => p,
                _ => panic!("duplicate fixture"),
            };
            assert_eq!(
                tree(&store.dir),
                before_prompt,
                "neither estimate nor prompt creates intent"
            );
            worker.confirm_duplicate(&pending, &prompt, now()).unwrap()
        } else {
            pending
        };
        let before = tree(&store.dir);
        let plan = worker
            .estimate(&attempt)
            .unwrap()
            .expect("new confirmed request has concrete estimate");
        assert_eq!(
            tree(&store.dir),
            before,
            "estimate must be read-only down to intent bytes"
        );
        assert_eq!(
            plan.before.retained_bytes,
            bytes_below(&before, "audio-history")
        );
        let (report, hooks) = hooked(
            TestHooks {
                fail_history: Some(HistoryCheckpoint::AfterClosure),
                ..Default::default()
            },
            || worker.persist(&attempt, &AtomicBool::new(false)),
        );
        assert!(hooks
            .seen_history
            .contains(&HistoryCheckpoint::AfterClosure));
        assert!(matches!(report.outcome, PersistOutcome::Failed(_)));
        let after = tree(&store.dir);
        let new_objects = bytes_below(&after, "audio-history/assets")
            - bytes_below(&before, "audio-history/assets");
        let intent_delta = bytes_below(&after, "audio-history/recovery") as i64
            - bytes_below(&before, "audio-history/recovery") as i64;
        assert_eq!(plan.added_object_bytes, new_objects);
        assert_eq!(plan.intent_delta_bytes, intent_delta);
        assert_eq!(plan.projected_bytes, bytes_below(&after, "audio-history"));
        for (path, bytes) in before
            .iter()
            .filter(|(path, _)| path.starts_with("audio-history/assets"))
        {
            assert_eq!(
                after.get(path),
                Some(bytes),
                "existing original and revisions must not be charged as new or overwritten"
            );
        }
        committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(view(&store).trials.len(), if duplicate { 2 } else { 1 });
    }
}

#[test]
fn wj02_estimate_over_quota_is_an_error_and_does_not_create_intent() {
    let temp = Temp::new();
    let store = storage(&temp);
    let worker = HistoryWorker::for_store(&store).unwrap();
    let attempt = worker.freeze(draft(22)).unwrap();
    let full = worker.estimate(&attempt).unwrap().unwrap();
    assert!(full.projected_bytes > 0);
    let before = tree(&store.dir);
    let (_, _) = hooked(
        TestHooks {
            quota: Some(HistoryQuota {
                limit_bytes: full.projected_bytes - 1,
            }),
            ..Default::default()
        },
        || {
            assert!(matches!(
                worker.estimate(&attempt),
                Err(HistoryError {
                    kind: HistoryErrorKind::QuotaExceeded
                })
            ));
        },
    );
    assert_eq!(tree(&store.dir), before);
    let (_, _) = hooked(
        TestHooks {
            quota: Some(HistoryQuota {
                limit_bytes: full.projected_bytes,
            }),
            ..Default::default()
        },
        || {
            assert!(worker.estimate(&attempt).unwrap().is_some());
        },
    );
    assert_eq!(tree(&store.dir), before);
}

#[test]
fn wj02_estimate_refuses_existing_intent_and_committed_operation_without_mutation() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let attempt = worker.freeze(draft(23)).unwrap();
    let (failed, _) = hooked(
        TestHooks {
            fail_history: Some(HistoryCheckpoint::AfterIntent),
            ..Default::default()
        },
        || worker.persist(&attempt, &AtomicBool::new(false)),
    );
    assert!(matches!(failed.outcome, PersistOutcome::Failed(_)));
    let before = tree(&store.dir);
    assert!(worker.estimate(&attempt).is_err());
    assert_eq!(tree(&store.dir), before);
    committed(worker.persist(&attempt, &AtomicBool::new(false)));
    let committed_bytes = tree(&store.dir);
    assert!(worker.estimate(&attempt).is_err());
    assert_eq!(tree(&store.dir), committed_bytes);
}

#[test]
fn wj02_estimate_refuses_damaged_original_instead_of_issuing_a_concrete_success() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = worker.freeze(draft(24)).unwrap();
    committed(worker.persist(&first, &AtomicBool::new(false)));
    let reference = only_trial(&store).input.audio.original;
    let second = worker.freeze(draft(25)).unwrap();
    fs::write(
        store.dir.join(format!(
            "audio-history/assets/{}.bin",
            reference.sha256.as_str()
        )),
        b"damaged synthetic object",
    )
    .unwrap();
    let before = tree(&store.dir);
    assert!(worker.estimate(&second).is_err());
    assert_eq!(tree(&store.dir), before);
}

fn wr2_trial(store: &Storage, id: &TrialId) -> TrialRevision {
    view(store)
        .trials
        .into_iter()
        .find(|t| &t.document.id == id)
        .unwrap()
        .document
}
fn wr2_run(store: &Storage, trial: &TrialId, id: &RunId) -> AnalysisRun {
    HistoryReader::new(store)
        .read_analysis(&wr2_trial(store, trial), id)
        .unwrap()
        .run
}
fn wr2_terminal(run: &AnalysisRun, state: AnalysisRunState) -> AnalysisRun {
    let mut terminal = run.clone();
    terminal.state = state;
    terminal.ended_at = Some(now());
    terminal.failure = Some(FailureCode {
        domain: FailureDomain::Analysis,
        code: if state == AnalysisRunState::Interrupted {
            "interrupted"
        } else {
            "fixture_failure"
        }
        .into(),
    });
    terminal
}
fn wr2_pending(store: &mut Storage, run: &AnalysisRun, operation: OperationId) -> Vec<u8> {
    let request = FrozenHistoryRequest::new(
        HistoryMutation::AddAnalysisRun {
            target: target(store, &run.trial),
            run: run.clone(),
        },
        vec![],
    )
    .unwrap();
    let base = ProgressHistoryHead.read_current(store).unwrap();
    let mut writer = HistoryWriter::new(store, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
    let prepared = match writer
        .prepare(operation.clone(), base.as_ref(), &request)
        .unwrap()
    {
        PrepareOutcome::Ready(p) => p,
        _ => panic!("fixture must prepare new terminal"),
    };
    assert!(matches!(
        writer.publish(&prepared).unwrap(),
        PublishOutcome::Published(_)
    ));
    drop(writer);
    fs::read(store.dir.join(format!(
        "audio-history/recovery/{}.json",
        operation.as_str()
    )))
    .unwrap()
}
fn wr2_resolve(worker: &mut HistoryWorker, run: &AnalysisRun) {
    let plan = worker
        .inspect_interrupted(&run.trial, &run.id)
        .expect("verified older intent must not block remaining Running");
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, now())
        .unwrap();
    committed(worker.resolve_interrupted(
        &run.trial,
        &run.id,
        &resolution,
        &AtomicBool::new(false),
    ));
}

#[test]
fn wr2_explicitly_rejected_terminal_intent_does_not_block_other_running_runs_or_trials() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = seed_running(&store, &mut worker, 1);
    let second = seed_running(&store, &mut worker, 2);
    let create = worker.freeze(draft(77)).unwrap();
    let other = committed(worker.persist(&create, &AtomicBool::new(false)));
    let third = running(&wr2_trial(&store, other.trial_id()), 3);
    let start = worker
        .freeze_mutation(
            HistoryMutation::AddAnalysisRun {
                target: target(&store, &third.trial),
                run: third.clone(),
            },
            vec![],
        )
        .unwrap();
    committed(worker.persist(&start, &AtomicBool::new(false)));
    let op = operation_id(9100);
    let terminal = wr2_partial(&store, &first);
    let bytes = wr2_pending(&mut store, &terminal, op.clone());
    wr2_resolve(&mut worker, &first);
    drop(worker);
    drop(store);
    let store = Storage::at(temp.root.join("host")).unwrap();
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let page = worker.recover_page(None).unwrap();
    assert!(
        page.candidates
            .iter()
            .any(|c| c.operation == op && c.state == RecoveryState::Conflict),
        "generic recovery keeps the retained conflict"
    );
    wr2_resolve(&mut worker, &second);
    wr2_resolve(&mut worker, &third);
    for run in [&first, &second, &third] {
        assert_eq!(
            wr2_run(&store, &run.trial, &run.id).state,
            AnalysisRunState::Interrupted
        );
    }
    assert_eq!(
        fs::read(
            store
                .dir
                .join(format!("audio-history/recovery/{}.json", op.as_str()))
        )
        .unwrap(),
        bytes
    );
    assert_eq!(view(&store).trials.len(), 2);
}

fn wr2_put<T: serde::Serialize>(store: &Storage, value: &T) -> BlobRef {
    let bytes = serde_json::to_vec(value).unwrap();
    let reference = BlobRef {
        sha256: digest(&bytes),
        bytes: bytes.len() as u64,
    };
    let path = store.dir.join(format!(
        "audio-history/assets/{}.bin",
        reference.sha256.as_str()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    reference
}
fn wr2_partial(store: &Storage, start: &AnalysisRun) -> AnalysisRun {
    use acoustic_analysis::{
        AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure, SampleValue,
        TimedValue,
    };
    let rms = 20.0 * (1234.0_f64 / 32768.0).log10();
    let report = AnalysisReport {
        schema_version: 1,
        metrics_version: "acoustic-metrics-v1".into(),
        library_version: "0.1.0".into(),
        profile: acoustic_analysis::AnalysisProfile::v1(),
        sample_rate: 8000,
        channels: 1,
        input_frames: 1,
        pitch_engine: None,
        status: AnalysisStatus::Partial,
        measures: Measures {
            duration_seconds: 1.0 / 8000.0,
            rms_dbfs: SampleValue::Finite(rms),
            rms_frames: vec![TimedValue {
                time_seconds: 1.0 / 16000.0,
                value: SampleValue::Finite(rms),
            }],
            low_intervals: vec![],
            low_total_seconds: 0.0,
            low_fraction: 0.0,
            pitch: PitchMeasure {
                frames: vec![],
                median_hz: SampleValue::Missing(MissingReason::TooShort),
                p10_hz: SampleValue::Missing(MissingReason::TooShort),
                p90_hz: SampleValue::Missing(MissingReason::TooShort),
                valid_frame_fraction: SampleValue::Missing(MissingReason::TooShort),
            },
        },
        quality: vec![],
    };
    report.validate().unwrap();
    let mut terminal = start.clone();
    terminal.state = AnalysisRunState::Partial;
    terminal.ended_at = Some(now());
    terminal.failure = None;
    terminal.result = Some(wr2_put(store, &report));
    terminal
}
fn wr2_replace_trial(store: &Storage, mut trial: TrialRevision, advance: bool) {
    let mut root = view(store).root.unwrap();
    let old = root.trials.get(&trial.id).unwrap().document.clone();
    if advance {
        trial.revision += 1;
        trial.previous = Some(old);
    }
    let reference = wr2_put(store, &trial);
    root.trials.get_mut(&trial.id).unwrap().document = reference;
    root.revision += 1;
    let reference = RootRef::new(wr2_put(store, &root));
    // Only an isolated fixture changes the pointer directly; all content addresses stay valid.
    let mut progress = store.read_progress().unwrap();
    progress.audio_history = Some(reference.clone());
    fs::write(
        store.dir.join("progress.json"),
        serde_json::to_vec(&progress).unwrap(),
    )
    .unwrap();
    HistoryReader::new(store)
        .verify_closure(&reference)
        .expect("manual fixture must be structurally valid before behavior assertion");
    assert!(view(store).diagnostics.is_empty());
}

#[test]
fn wr2_nonancestor_target_conflict_is_not_treated_as_retired() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = seed_running(&store, &mut worker, 1);
    let second = seed_running(&store, &mut worker, 2);
    wr2_pending(
        &mut store,
        &wr2_terminal(&first, AnalysisRunState::Failed),
        operation_id(9200),
    );
    let mut fork = only_trial(&store);
    fork.analysis.remove(&second.id);
    wr2_replace_trial(&store, fork, false); // Same revision, different branch; not an ancestor.
    let before = tree(&store.dir);
    assert!(worker.inspect_interrupted(&first.trial, &first.id).is_err());
    assert_eq!(tree(&store.dir), before);
}

#[test]
fn wr2_retired_intent_damage_is_still_rejected() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = seed_running(&store, &mut worker, 1);
    let second = seed_running(&store, &mut worker, 2);
    let op = operation_id(9300);
    wr2_pending(
        &mut store,
        &wr2_terminal(&first, AnalysisRunState::Failed),
        op.clone(),
    );
    wr2_resolve(&mut worker, &first);
    let path = store
        .dir
        .join(format!("audio-history/recovery/{}.json", op.as_str()));
    let mut intent: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    intent["mutation_json"] = serde_json::Value::String("{}".into());
    fs::write(&path, serde_json::to_vec(&intent).unwrap()).unwrap();
    let before = tree(&store.dir);
    assert!(worker
        .inspect_interrupted(&second.trial, &second.id)
        .is_err());
    assert_eq!(tree(&store.dir), before);
}

#[test]
fn wr2_receipt_without_exact_terminal_run_never_returns_committed() {
    for missing in [true, false] {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let start = seed_running(&store, &mut worker, 1);
        let terminal = wr2_terminal(&start, AnalysisRunState::Failed);
        let attempt = worker
            .freeze_mutation(
                HistoryMutation::AddAnalysisRun {
                    target: target(&store, &start.trial),
                    run: terminal.clone(),
                },
                vec![],
            )
            .unwrap();
        committed(worker.persist(&attempt, &AtomicBool::new(false)));
        let mut changed = only_trial(&store);
        if missing {
            changed.analysis.remove(&start.id);
        } else {
            let mut wrong = terminal;
            wrong.failure.as_mut().unwrap().code = "other_failure".into();
            changed
                .analysis
                .insert(start.id.clone(), wr2_put(&store, &wrong));
        }
        wr2_replace_trial(&store, changed, true);
        let root = view(&store).root.unwrap();
        assert!(root.receipts.contains_key(attempt.operation()));
        let before = tree(&store.dir);
        let report = worker.persist(&attempt, &AtomicBool::new(false));
        assert!(
            !matches!(report.outcome, PersistOutcome::Committed(_)),
            "receipt and existing trial alone do not prove the requested terminal"
        );
        assert_eq!(tree(&store.dir), before);
    }
}

#[test]
fn wr2_old_running_receipt_cannot_return_a_new_running_commit_after_terminal() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let create = worker.freeze(draft(1234)).unwrap();
    committed(worker.persist(&create, &AtomicBool::new(false)));
    let start = running(&only_trial(&store), 1);
    let attempt = worker
        .freeze_mutation(
            HistoryMutation::AddAnalysisRun {
                target: target(&store, &start.trial),
                run: start.clone(),
            },
            vec![],
        )
        .unwrap();
    committed(worker.persist(&attempt, &AtomicBool::new(false)));
    let terminal = wr2_terminal(&start, AnalysisRunState::Failed);
    let end = worker
        .freeze_mutation(
            HistoryMutation::AddAnalysisRun {
                target: target(&store, &start.trial),
                run: terminal.clone(),
            },
            vec![],
        )
        .unwrap();
    committed(worker.persist(&end, &AtomicBool::new(false)));
    let latest_root = ProgressHistoryHead.read_current(&store).unwrap().unwrap();
    let latest_trial = only_trial(&store);
    let original = HistoryReader::new(&store)
        .read_original(&latest_trial.input.audio.original)
        .unwrap();
    assert_eq!(original, pcm_wav(1234));
    let before = tree(&store.dir);
    let report = worker.persist(&attempt, &AtomicBool::new(false));
    assert!(
        !matches!(&report.outcome, PersistOutcome::Committed(_)),
        "old Running receipt grants no execution eligibility"
    );
    let saved = match &report.outcome {
        PersistOutcome::AlreadyTerminal(saved) => saved,
        _ => panic!("verified terminal must be returned explicitly for viewing only"),
    };
    assert_eq!(saved.root(), &latest_root);
    assert_eq!(saved.trial(), &latest_trial);
    assert_eq!(saved.target(), &target(&store, &start.trial));
    assert_eq!(
        saved.audio_hash(),
        &latest_trial.input.audio.original.sha256
    );
    assert_eq!(
        HistoryReader::new(&store)
            .read_analysis(saved.trial(), &start.id)
            .unwrap()
            .run,
        terminal
    );
    assert_eq!(
        HistoryReader::new(&store)
            .read_original(&saved.trial().input.audio.original)
            .unwrap(),
        original
    );
    assert_eq!(wr2_run(&store, &start.trial, &start.id), terminal);
    assert_eq!(tree(&store.dir), before);
}

#[test]
fn wr2_restarted_terminal_recovery_requires_all_candidate_confirmation() {
    for interrupted in [false, true] {
        let temp = Temp::new();
        let mut store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let first = seed_running(&store, &mut worker, 1);
        let second = seed_running(&store, &mut worker, 2);
        let terminal = if interrupted {
            wr2_terminal(&first, AnalysisRunState::Interrupted)
        } else {
            wr2_partial(&store, &first)
        };
        let op = operation_id(9400);
        wr2_pending(&mut store, &terminal, op.clone());
        let competing_op = operation_id(9401);
        let competing = wr2_pending(
            &mut store,
            &wr2_terminal(&second, AnalysisRunState::Failed),
            competing_op.clone(),
        );
        drop(worker);
        drop(store);
        let store = Storage::at(temp.root.join("host")).unwrap();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let before = tree(&store.dir);
        match worker.recovery_attempt(&op, vec![]) {
            Err(_) => {}
            Ok(attempt) => assert!(
                !matches!(
                    worker.persist(&attempt, &AtomicBool::new(false)).outcome,
                    PersistOutcome::Committed(_)
                ),
                "generic recovery cannot retire other candidates without a resolution"
            ),
        }
        assert_eq!(tree(&store.dir), before);
        assert_eq!(wr2_run(&store, &first.trial, &first.id), first);
        let plan = worker.inspect_interrupted(&first.trial, &first.id).unwrap();
        assert_eq!(plan.candidates().len(), 2);
        let resolution = worker
            .confirm_interrupted(plan, InterruptedChoice::Recover(op), now())
            .unwrap();
        committed(worker.resolve_interrupted(
            &first.trial,
            &first.id,
            &resolution,
            &AtomicBool::new(false),
        ));
        assert_eq!(wr2_run(&store, &first.trial, &first.id), terminal);
        assert_eq!(wr2_run(&store, &second.trial, &second.id), second);
        assert_eq!(
            fs::read(store.dir.join(format!(
                "audio-history/recovery/{}.json",
                competing_op.as_str()
            )))
            .unwrap(),
            competing
        );
    }
}

fn wr3_retired_fixture(
    store: &mut Storage,
    worker: &mut HistoryWorker,
) -> (AnalysisRun, AnalysisRun, OperationId) {
    let first = seed_running(store, worker, 1);
    let second = seed_running(store, worker, 2);
    let operation = operation_id(9600);
    let pending = wr2_partial(store, &first);
    wr2_pending(store, &pending, operation.clone());
    wr2_resolve(worker, &first);
    let page = worker.recover_page(None).unwrap();
    assert!(page
        .candidates
        .iter()
        .any(|c| c.operation == operation && c.state == RecoveryState::Conflict));
    let plan = worker
        .inspect_interrupted(&second.trial, &second.id)
        .expect("fixture: genuine ancestor intent is classified separately before adding a fault");
    assert!(!plan.candidates().iter().any(|c| c.operation == operation));
    (first, second, operation)
}

#[test]
fn wr3_retired_intent_whitespace_change_after_confirmation_invalidates_resolution() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let (_, second, operation) = wr3_retired_fixture(&mut store, &mut worker);
    let plan = worker
        .inspect_interrupted(&second.trial, &second.id)
        .unwrap();
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, now())
        .unwrap();
    let path = store.dir.join(format!(
        "audio-history/recovery/{}.json",
        operation.as_str()
    ));
    let previous = fs::read(&path).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&previous).unwrap();
    let mut replacement = serde_json::to_vec_pretty(&value).unwrap();
    replacement.extend_from_slice(b"\n \n");
    assert_ne!(
        replacement, previous,
        "fixture must change the raw intent digest"
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&replacement).unwrap(),
        value
    );
    assert_ne!(digest(&replacement), digest(&previous));
    fs::write(&path, &replacement).unwrap();
    let (reread, exact) = crate::audio_history::recovery::read_intent(&store, &operation)
        .unwrap()
        .expect("whitespace-only mutation remains a strict readable intent");
    assert_eq!(reread.operation, operation);
    assert_eq!(reread.request.as_str(), value["request"].as_str().unwrap());
    assert_eq!(
        reread.mutation_json,
        value["mutation_json"].as_str().unwrap()
    );
    assert_eq!(exact, replacement);
    // A newly observed plan is still legal: this is stale confirmation, not a damaged fixture.
    assert!(worker
        .inspect_interrupted(&second.trial, &second.id)
        .is_ok());
    let before = tree(&store.dir);
    let report = worker.resolve_interrupted(
        &second.trial,
        &second.id,
        &resolution,
        &AtomicBool::new(false),
    );
    assert!(matches!(report.outcome, PersistOutcome::Failed(_)));
    assert_eq!(tree(&store.dir), before);
    assert_eq!(wr2_run(&store, &second.trial, &second.id), second);
}

#[test]
fn wr3_retired_intent_does_not_mask_separate_damage_or_unresolved_branch_conflict() {
    for damaged in [true, false] {
        let temp = Temp::new();
        let mut store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let (first, second, retired) = wr3_retired_fixture(&mut store, &mut worker);
        let retired_path = store
            .dir
            .join(format!("audio-history/recovery/{}.json", retired.as_str()));
        let retired_bytes = fs::read(&retired_path).unwrap();
        let other = operation_id(9601);
        if damaged {
            fs::write(
                store
                    .dir
                    .join(format!("audio-history/recovery/{}.json", other.as_str())),
                b"{ independent broken synthetic intent",
            )
            .unwrap();
        } else {
            wr2_pending(
                &mut store,
                &wr2_terminal(&second, AnalysisRunState::Failed),
                other.clone(),
            );
            // Keep the retired target as a strict ancestor, but fork the current revision.
            // The new pending intent targets the displaced current document, not an ancestor.
            let mut fork = wr2_trial(&store, &second.trial);
            let mut first_terminal = wr2_run(&store, &first.trial, &first.id);
            first_terminal.ended_at.as_mut().unwrap().utc_millis += 1;
            fork.analysis
                .insert(first.id.clone(), wr2_put(&store, &first_terminal));
            wr2_replace_trial(&store, fork, false);
            let page = worker.recover_page(None).unwrap();
            assert!(page
                .candidates
                .iter()
                .any(|c| c.operation == retired && c.state == RecoveryState::Conflict));
            assert!(page
                .candidates
                .iter()
                .any(|c| c.operation == other && c.state == RecoveryState::Conflict));
        }
        let before = tree(&store.dir);
        assert!(worker.inspect_interrupted(&second.trial, &second.id).is_err(),
            "separating a verified old intent must not filter unrelated diagnostics or unresolved conflicts");
        assert_eq!(tree(&store.dir), before);
        assert_eq!(fs::read(retired_path).unwrap(), retired_bytes);
        assert_eq!(wr2_run(&store, &second.trial, &second.id), second);
    }
}

#[test]
fn wr3_missing_result_accepts_only_identical_payload_through_explicit_resolution() {
    let temp = Temp::new();
    let mut store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let running = seed_running(&store, &mut worker, 1);
    let terminal = wr2_partial(&store, &running);
    let reference = terminal.result.as_ref().unwrap();
    let result_path = store.dir.join(format!(
        "audio-history/assets/{}.bin",
        reference.sha256.as_str()
    ));
    let payload = fs::read(&result_path).unwrap();
    assert_eq!(digest(&payload), reference.sha256);
    assert_eq!(payload.len() as u64, reference.bytes);
    let operation = operation_id(9700);
    let intent_bytes = wr2_pending(&mut store, &terminal, operation.clone());
    let expected_request = serde_json::from_slice::<serde_json::Value>(&intent_bytes).unwrap()
        ["request"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::remove_file(&result_path).unwrap(); // Only this uncommitted synthetic result object is removed.
    drop(worker);
    drop(store);
    let store = Storage::at(temp.root.join("host")).unwrap();
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let page = worker.recover_page(None).unwrap();
    assert!(page.diagnostics.is_empty());
    let candidate = page
        .candidates
        .iter()
        .find(|c| c.operation == operation)
        .unwrap();
    assert_eq!(candidate.state, RecoveryState::PayloadMissing);
    assert!(candidate.missing.contains(reference));
    let before = tree(&store.dir);
    let plan = worker
        .inspect_interrupted(&running.trial, &running.id)
        .unwrap();
    // A different but valid report is an incorrect payload, rather than a JSON parser failure.
    let mut wrong: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    wrong["library_version"] = serde_json::Value::String("0.1.1".into());
    let wrong = serde_json::to_vec(&wrong).unwrap();
    let wrong_report: acoustic_analysis::AnalysisReport = serde_json::from_slice(&wrong).unwrap();
    wrong_report.validate().unwrap();
    assert_ne!(digest(&wrong), reference.sha256);
    assert!(worker
        .confirm_interrupted(
            plan,
            InterruptedChoice::RecoverWithPayload(operation.clone(), Arc::from(wrong)),
            now()
        )
        .is_err());
    assert_eq!(tree(&store.dir), before);
    assert_eq!(wr2_run(&store, &running.trial, &running.id), running);
    let plan = worker
        .inspect_interrupted(&running.trial, &running.id)
        .unwrap();
    let resolution = worker
        .confirm_interrupted(
            plan,
            InterruptedChoice::RecoverWithPayload(operation.clone(), Arc::from(payload.clone())),
            now(),
        )
        .unwrap();
    assert_eq!(
        tree(&store.dir),
        before,
        "confirming recovery does not itself publish missing payload"
    );
    let saved = committed(worker.resolve_interrupted(
        &running.trial,
        &running.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    assert_eq!(saved.trial_id(), &running.trial);
    assert_eq!(wr2_run(&store, &running.trial, &running.id), terminal);
    assert_eq!(fs::read(result_path).unwrap(), payload);
    let root = view(&store).root.unwrap();
    assert_eq!(
        root.receipts.get(&operation).unwrap().request.as_str(),
        expected_request
    );
    assert_eq!(
        root.receipts.len(),
        3,
        "create, Running, and the original terminal operation only"
    );
    assert_eq!(
        HistoryReader::new(&store)
            .read_original(&saved.trial().input.audio.original)
            .unwrap(),
        pcm_wav(1234)
    );
    let after = tree(&store.dir);
    committed(worker.resolve_interrupted(
        &running.trial,
        &running.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    assert_eq!(
        tree(&store.dir),
        after,
        "same resolution retries no new operation or payload"
    );
}

#[path = "jobs/interrupted_tests.rs"]
mod interrupted_acceptance;

// Independent 5A confirmation tests use these existing writer fault checkpoints.
// Private hook fields stay private. This wraps existing real writer checkpoints.
#[derive(Clone, Copy)]
pub(super) enum HistoryAuthorFault {
    BeforePointer,
    AfterPointer,
    BeforeReadback,
    AfterReadback,
}
pub(super) fn history_author_fault<T>(fault: HistoryAuthorFault, body: impl FnOnce() -> T) -> T {
    let mut hooks = TestHooks::default();
    match fault {
        HistoryAuthorFault::BeforePointer => {
            hooks.fail_progress = Some(ProgressCheckpoint::BeforePointer)
        }
        HistoryAuthorFault::AfterPointer => {
            hooks.fail_progress = Some(ProgressCheckpoint::AfterPointer)
        }
        HistoryAuthorFault::BeforeReadback => hooks.fail_worker = Some(WorkerPoint::BeforeReadback),
        HistoryAuthorFault::AfterReadback => hooks.fail_worker = Some(WorkerPoint::AfterReadback),
    }
    let expected_progress = hooks.fail_progress;
    let expected_worker = hooks.fail_worker;
    let (value, observed) = hooked(hooks, body);
    if let Some(point) = expected_progress {
        assert!(
            observed.seen_progress.contains(&point),
            "fixture fault not reached"
        );
    }
    if let Some(point) = expected_worker {
        assert!(
            observed.seen_worker.contains(&point),
            "fixture fault not reached"
        );
    }
    value
}
pub(super) fn history_author_quota<T>(limit_bytes: u64, body: impl FnOnce() -> T) -> T {
    hooked(
        TestHooks {
            quota: Some(HistoryQuota { limit_bytes }),
            ..Default::default()
        },
        body,
    )
    .0
}

// AH-S6-01/02/03: independently authored against the approved stage 6 contract.
mod stage6_goal_tests {
    use super::*;

    fn assert_goal(saved: &SavedTrial, text: Option<&str>) {
        match (saved.trial().input.goal.as_ref(), text) {
            (None, None) => {}
            (Some(goal), Some(text)) => {
                assert_eq!(goal.text, text);
                // Independent SHA-256 bytes oracle; no goal normalization helper.
                assert_eq!(goal.version, digest(text.as_bytes()));
            }
            _ => panic!("saved optional goal differs from requested goal"),
        }
        assert_eq!(saved.trial().input.reference.text, REFERENCE);
    }

    #[test]
    fn optional_empty_goal_is_unset() {
        for goal in [None, Some(String::new())] {
            let temp = Temp::new();
            let store = storage(&temp);
            let mut worker = HistoryWorker::for_store(&store).unwrap();
            let attempt = worker.freeze(draft(51).with_goal(goal).unwrap()).unwrap();
            let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
            assert_goal(&saved, None);
            assert_eq!(
                HistoryReader::new(&store)
                    .read_original(&saved.trial().input.audio.original)
                    .unwrap(),
                pcm_wav(51)
            );
        }
    }

    #[test]
    fn scalar_boundaries_preserve_multiline_original() {
        for count in [999, 1000] {
            let text = format!(" \n日本😀{}\n ", "𠮷".repeat(count - 7));
            assert_eq!(text.chars().count(), count);
            let temp = Temp::new();
            let store = storage(&temp);
            let mut worker = HistoryWorker::for_store(&store).unwrap();
            let attempt = worker
                .freeze(draft(52).with_goal(Some(text.clone())).unwrap())
                .unwrap();
            let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
            assert_goal(&saved, Some(&text));
        }
    }

    #[test]
    fn invalid_goal_rejects_without_writing_and_length_takes_priority() {
        let temp = Temp::new();
        let store = storage(&temp);
        let before = tree(&temp.root);
        for (text, kind) in [
            ("😀".repeat(1001), HistoryErrorKind::LimitExceeded),
            (" ".repeat(1001), HistoryErrorKind::LimitExceeded),
            (" \n\t　".into(), HistoryErrorKind::InvalidDocument),
        ] {
            let error = match draft(53).with_goal(Some(text)) {
                Ok(_) => panic!("invalid goal accepted"),
                Err(error) => error,
            };
            assert_eq!(error.kind, kind);
        }
        assert_eq!(tree(&temp.root), before);
        assert!(view(&store).trials.is_empty());
    }

    #[test]
    fn freeze_and_reopen_keep_each_goal_and_all_originals() {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let a = worker
            .freeze(draft(54).with_goal(Some(" 目標A\n原文 ".into())).unwrap())
            .unwrap();
        let b_draft = draft(55).with_goal(Some("目標B".into())).unwrap();
        let a = committed(worker.persist(&a, &AtomicBool::new(false)));
        let b = worker.freeze(b_draft).unwrap();
        let b = committed(worker.persist(&b, &AtomicBool::new(false)));
        assert_goal(&a, Some(" 目標A\n原文 "));
        assert_goal(&b, Some("目標B"));
        assert_ne!(a.trial().input.goal, b.trial().input.goal);
        drop(worker);
        drop(store);
        let store = Storage::at(temp.root.join("host")).unwrap();
        let worker = HistoryWorker::for_store(&store).unwrap();
        for (expected, sample) in [(&a, 54), (&b, 55)] {
            let reopened = worker.load_saved(expected.trial_id()).unwrap();
            assert_eq!(reopened.trial(), expected.trial());
            assert_eq!(
                HistoryReader::new(&store)
                    .read_original(&reopened.trial().input.audio.original)
                    .unwrap(),
                pcm_wav(sample)
            );
        }
        assert_eq!(
            store.read_progress().unwrap().study_seconds["2026-12-15"],
            31
        );
    }

    #[test]
    fn failed_save_retries_same_frozen_goal_and_operation_once() {
        for point in [
            HistoryCheckpoint::BeforeIntent,
            HistoryCheckpoint::AfterIntent,
            HistoryCheckpoint::BeforeClosure,
        ] {
            let temp = Temp::new();
            let store = storage(&temp);
            let mut worker = HistoryWorker::for_store(&store).unwrap();
            let attempt = worker
                .freeze(draft(56).with_goal(Some("固定目標\n😀".into())).unwrap())
                .unwrap();
            let operation = attempt.operation().clone();
            let hash = attempt.request_hash().clone();
            let (failed, hooks) = hooked(
                TestHooks {
                    fail_history: Some(point),
                    ..Default::default()
                },
                || worker.persist(&attempt, &AtomicBool::new(false)),
            );
            assert!(hooks.seen_history.contains(&point));
            assert!(matches!(failed.outcome, PersistOutcome::Failed(_)));
            let _next = draft(57).with_goal(Some("次の目標".into())).unwrap();
            let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
            let again = committed(worker.persist(&attempt, &AtomicBool::new(false)));
            assert_goal(&saved, Some("固定目標\n😀"));
            assert_eq!(again.trial(), saved.trial());
            assert_eq!(attempt.operation(), &operation);
            assert_eq!(attempt.request_hash(), &hash);
            let final_view = view(&store);
            assert_eq!(final_view.trials.len(), 1);
            assert_eq!(final_view.root.unwrap().receipts.len(), 1);
        }
    }

    #[test]
    fn cancellation_preserves_previous_trial_and_retry_goal() {
        let temp = Temp::new();
        let store = storage(&temp);
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let prior = worker
            .freeze(draft(58).with_goal(Some("前の目標".into())).unwrap())
            .unwrap();
        let prior = committed(worker.persist(&prior, &AtomicBool::new(false)));
        let attempt = worker
            .freeze(draft(59).with_goal(Some("取消し後も保持".into())).unwrap())
            .unwrap();
        let cancelled = worker.persist(&attempt, &AtomicBool::new(true));
        assert!(matches!(
            cancelled.outcome,
            PersistOutcome::CancelledBeforeCommit
        ));
        assert_eq!(only_trial(&store), *prior.trial());
        let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_goal(&saved, Some("取消し後も保持"));
        assert_eq!(
            worker.load_saved(prior.trial_id()).unwrap().trial(),
            prior.trial()
        );
    }
}
