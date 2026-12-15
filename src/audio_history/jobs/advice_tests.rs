// Independent B-J persistence, send-permission, and recovery tests.
use super::*;
// AdviceJobPoint is provided by jobs via super::* (X contract).
use crate::store::{ProgressCheckpoint, ProgressFaultError};
use std::cell::RefCell;
#[derive(Default)]
struct Hooks {
    quota: Option<HistoryQuota>,
    stop: Option<(bool, bool)>,
    now: Option<RecordedAt>,
    ids: Option<(RunId, OperationId, OperationId)>,
    fail_history: Option<HistoryCheckpoint>,
    fail_progress: Option<ProgressCheckpoint>,
    fail_worker: Option<jobs_tests::WorkerPoint>,
    fail_event: Option<fn(&AdviceJobPoint) -> bool>,
    on_event: Option<Box<dyn FnMut(&AdviceJobPoint)>>,
    history: Vec<HistoryCheckpoint>,
    progress: Vec<ProgressCheckpoint>,
    worker: Vec<jobs_tests::WorkerPoint>,
    events: Vec<AdviceJobPoint>,
}
thread_local! { static ADVICE_HOOKS: RefCell<Option<Hooks>> = const {RefCell::new(None)}; }
fn hooked<T>(hooks: Hooks, body: impl FnOnce() -> T) -> (T, Hooks) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ADVICE_HOOKS.with(|s| {
                s.borrow_mut().take();
            });
        }
    }
    ADVICE_HOOKS.with(|s| {
        assert!(s.borrow().is_none(), "no nested test scope");
        *s.borrow_mut() = Some(hooks);
    });
    let reset = Reset;
    let result = body();
    let observation = ADVICE_HOOKS.with(|s| s.borrow_mut().take().unwrap());
    drop(reset);
    (result, observation)
}
fn io_failure() -> HistoryError {
    HistoryError {
        kind: HistoryErrorKind::Io,
    }
}
pub(super) fn test_quota() -> Option<HistoryQuota> {
    ADVICE_HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.quota))
}
pub(super) fn test_now() -> Option<RecordedAt> {
    ADVICE_HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.now))
}
pub(super) fn test_ids() -> Option<(RunId, OperationId, OperationId)> {
    ADVICE_HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.ids.clone()))
}
pub(super) fn history_checkpoint(p: HistoryCheckpoint) -> Result<(), HistoryError> {
    let fail = ADVICE_HOOKS.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(h) = s.as_mut() {
            h.history.push(p);
            h.fail_history == Some(p)
        } else {
            false
        }
    });
    if fail {
        Err(io_failure())
    } else {
        Ok(())
    }
}
pub(super) fn progress_checkpoint(p: ProgressCheckpoint) -> Result<(), ProgressFaultError> {
    let fail = ADVICE_HOOKS.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(h) = s.as_mut() {
            h.progress.push(p);
            h.fail_progress == Some(p)
        } else {
            false
        }
    });
    if fail {
        Err(ProgressFaultError::Io)
    } else {
        Ok(())
    }
}
pub(super) fn worker_checkpoint(p: jobs_tests::WorkerPoint) -> Result<(), HistoryError> {
    let fail = ADVICE_HOOKS.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(h) = s.as_mut() {
            h.worker.push(p);
            h.fail_worker == Some(p)
        } else {
            false
        }
    });
    if fail {
        Err(io_failure())
    } else {
        Ok(())
    }
}
pub(super) fn event(p: AdviceJobPoint) -> Result<(), HistoryError> {
    let (fail, mut callback) = ADVICE_HOOKS.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(h) = s.as_mut() {
            let fail = h.fail_event.is_some_and(|f| f(&p));
            h.events.push(p);
            (fail, h.on_event.take())
        } else {
            (false, None)
        }
    });
    if let Some(callback) = &mut callback {
        callback(&p);
    }
    ADVICE_HOOKS.with(|s| {
        if let Some(h) = s.borrow_mut().as_mut() {
            h.on_event = callback;
        }
    });
    if fail {
        Err(io_failure())
    } else {
        Ok(())
    }
}
pub(super) fn test_stop_evidence() -> Option<(bool, bool)> {
    ADVICE_HOOKS.with(|s| s.borrow().as_ref().and_then(|h| h.stop))
}

// Existing 4A APIs exercise the new Advice obligation, without inventing J entry points.
fn advice_time() -> RecordedAt {
    RecordedAt {
        utc_millis: 1_700_000_000_000,
        offset_minutes: 540,
    }
}
fn advice_sha(b: &[u8]) -> Sha256 {
    Sha256::parse(&crate::assets::sha256(b).unwrap()).unwrap()
}
fn saved_fixture() -> (
    crate::store::i2_gate_tests::Temp,
    Storage,
    Vec<u8>,
    SavedTrial,
) {
    let temp = crate::store::i2_gate_tests::Temp::new();
    let store = Storage::at(temp.root.join("host")).unwrap();
    store
        .save_progress(&crate::store::Progress::default())
        .unwrap();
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
    bytes.extend(1i16.to_le_bytes());
    let metadata = DraftMetadata {
        source: SourceTag {
            host: "wordweave5".into(),
            id: "synthetic-j".into(),
            version: advice_sha(b"v1").as_str().into(),
        },
        reference: "The sun is bright.".into(),
        origin: Origin::Imported,
        warnings: vec![],
        capture: CaptureProfile {
            device: None,
            distance: None,
            gain: None,
            environment: None,
            confirmed_at: None,
            version: advice_sha(
                br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
            ),
        },
        claim: PracticeClaim::Reference,
    };
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let draft = worker
        .freeze(
            SaveDraft::new(
                qwen_audio::AudioInput::parse(bytes.clone()).unwrap(),
                metadata,
            )
            .unwrap(),
        )
        .unwrap();
    let saved = must_commit(worker.persist(&draft, &AtomicBool::new(false)));
    drop(worker);
    (temp, store, bytes, saved)
}
fn must_commit(report: PersistReport) -> SavedTrial {
    match report.outcome {
        PersistOutcome::Committed(s) => s,
        _ => panic!("fixture commit required"),
    }
}
fn seed_advice(worker: &mut HistoryWorker, saved: &SavedTrial) -> (AdviceRun, SavedTrial) {
    let run = AdviceRun {
        schema_version: 1,
        id: RunId::parse("55555555-5555-4555-8555-000000000071").unwrap(),
        trial: saved.trial_id().clone(),
        audio: saved.audio_hash().clone(),
        reference: saved.reference_hash().clone(),
        confirmed_at: advice_time(),
        confirmation: advice_sha(b"explicit synthetic confirmation"),
        destination: advice_sha(b"synthetic workspace").as_str().into(),
        versions: AdviceVersions {
            provider: "fixture".into(),
            prompt: "1".into(),
            parser: "1".into(),
        },
        state: AdviceRunState::Sending,
        send: SendCertainty::NotSent,
        started_at: advice_time(),
        ended_at: None,
        result: None,
        failure: None,
    };
    let attempt = worker
        .freeze_mutation(
            HistoryMutation::AddAdviceRun {
                target: saved.target().clone(),
                run: run.clone(),
            },
            vec![],
        )
        .unwrap();
    (
        run,
        must_commit(worker.persist(&attempt, &AtomicBool::new(false))),
    )
}
#[test]
fn bj04_advice_keep_pending_is_pure_and_explicit_interrupted_is_unknown_without_evidence() {
    let (_temp, store, original, saved) = saved_fixture();
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let (run, sending) = seed_advice(&mut worker, &saved);
    let before = crate::store::i2_gate_tests::tree(&store.dir);
    let plan = worker
        .inspect_interrupted(&run.trial, &run.id)
        .expect("Advice Sending must be inspected");
    assert!(plan.candidates().is_empty());
    let keep = worker
        .confirm_interrupted(plan, InterruptedChoice::KeepPending, advice_time())
        .unwrap();
    let _ = worker.resolve_interrupted(&run.trial, &run.id, &keep, &AtomicBool::new(false));
    assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before);
    let plan = worker.inspect_interrupted(&run.trial, &run.id).unwrap();
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, advice_time())
        .unwrap();
    let saved = must_commit(worker.resolve_interrupted(
        &run.trial,
        &run.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    let actual = HistoryReader::new(&store)
        .read_advice(saved.trial(), &run.id)
        .unwrap();
    let mut expected = run;
    expected.state = AdviceRunState::Interrupted;
    expected.send = SendCertainty::MayHaveBeenSent;
    expected.ended_at = Some(advice_time());
    expected.failure = Some(FailureCode {
        domain: FailureDomain::Advice,
        code: "interrupted".into(),
    });
    assert_eq!(actual.run, expected);
    assert!(actual.result.is_none());
    assert_eq!(saved.trial().match_evidence, sending.trial().match_evidence);
    assert_eq!(
        HistoryReader::new(&store)
            .read_original(&saved.trial().input.audio.original)
            .unwrap(),
        original
    );
}

#[path = "../../../tools/qwen-audio/tests/fixtures/reuse/mod.rs"]
mod wire_fixture;
use crate::qwen_reading::saved::{AdviceClaim, AdviceContext};
fn job_context() -> AdviceContext {
    AdviceContext {
        input_generation: 1,
        connection_generation: 1,
        editing: false,
    }
}
fn prepared_claim(
    worker: &mut HistoryWorker,
    saved: &SavedTrial,
    control: &JobControl,
    wire: Arc<wire_fixture::Wire>,
) -> AdviceClaim {
    let mut preparation = worker
        .prepare_advice(
            saved,
            control,
            job_context(),
            wire_fixture::Store::configured(),
            wire,
        )
        .ok()
        .expect("valid saved preparation");
    assert!(!preparation.cleanup_warning);
    let id = preparation.prepared.preview().unwrap().id;
    preparation
        .prepared
        .claim_advice(id, saved, job_context())
        .ok()
        .unwrap()
}
#[test]
fn bj02_actual_pointer_commit_with_failed_publish_or_afterpointer_never_grants_send() {
    for publish_failed in [true, false] {
        let (_temp, store, original, saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let control = JobControl::new(1, 0);
        let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
        let claim = prepared_claim(&mut worker, &saved, &control, wire.clone());
        let hooks = if publish_failed {
            Hooks {
                fail_event: Some(|p| matches!(p, AdviceJobPoint::AfterPointerWrite)),
                ..Hooks::default()
            }
        } else {
            Hooks {
                fail_progress: Some(ProgressCheckpoint::AfterPointer),
                ..Hooks::default()
            }
        };
        let (outcome, seen) = hooked(hooks, || worker.begin_advice(claim, &control));
        let stop = outcome
            .err()
            .expect("failure report after disk commit must not issue StartedAdvice");
        if publish_failed {
            assert!(seen.events.contains(&AdviceJobPoint::AfterPointerWrite));
        } else {
            assert!(seen.progress.contains(&ProgressCheckpoint::AfterPointer));
        }
        assert!(stop.stopped());
        assert!(
            stop.saved().is_some(),
            "actual committed Sending is retained"
        );
        let current = worker.load_saved(saved.trial_id()).unwrap();
        assert_eq!(current.trial().advice.len(), 1);
        let run_id = current.trial().advice.keys().next().unwrap();
        let disk = HistoryReader::new(&store)
            .read_advice(current.trial(), run_id)
            .unwrap();
        assert_eq!(disk.run.state, AdviceRunState::Sending);
        assert!(disk.result.is_none());
        assert_eq!(wire.count(), 0);
        if let Some(retry) = stop.into_retry() {
            let _ = worker.persist(&retry, &AtomicBool::new(false));
        }
        assert_eq!(wire.count(), 0, "saved-only retry cannot mint permission");
        assert_eq!(
            HistoryReader::new(&store)
                .read_original(&current.trial().input.audio.original)
                .unwrap(),
            original
        );
    }
}
#[test]
fn bj03_received_result_survives_assembly_failure_and_saved_only_retry_without_post() {
    const MISMATCH: &str = r#"{"assessment":"reference_mismatch","heard_text":"A different sentence.","summary":"Read the fixed reference again.","strengths":[],"improvements":[],"unassessable_reason":null}"#;
    for feedback in [wire_fixture::ASSESSED, wire_fixture::UNASSESSABLE, MISMATCH] {
        let (_temp, store, original, saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let control = JobControl::new(1, 0);
        let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(feedback));
        let claim = prepared_claim(&mut worker, &saved, &control, wire.clone());
        let started = worker
            .begin_advice(claim, &control)
            .ok()
            .expect("fresh Sending commit/readback");
        assert_eq!(wire.count(), 0, "begin alone cannot POST");
        let completion = std::thread::spawn(move || dispatch_advice(started))
            .join()
            .unwrap();
        assert_eq!(wire.count(), 1);
        assert!(completion.started());
        let result = completion.result().expect("valid parser result").clone();
        let terminal = completion.run().clone();
        let operation = completion.operation().clone();
        let (failed, seen) = hooked(
            Hooks {
                fail_event: Some(|p| matches!(p, AdviceJobPoint::BeforeAssembly)),
                ..Hooks::default()
            },
            || worker.advice_terminal_attempt(&completion),
        );
        assert!(failed.is_err());
        assert!(seen.events.contains(&AdviceJobPoint::BeforeAssembly));
        assert_eq!(completion.run(), &terminal);
        assert_eq!(completion.result(), Some(&result));
        assert_eq!(completion.operation(), &operation);
        let attempt = worker.advice_terminal_attempt(&completion).unwrap();
        assert_eq!(attempt.operation(), &operation);
        let (failed, seen) = hooked(
            Hooks {
                fail_history: Some(HistoryCheckpoint::AfterIntent),
                ..Hooks::default()
            },
            || worker.persist(&attempt, &AtomicBool::new(false)),
        );
        assert!(seen.history.contains(&HistoryCheckpoint::AfterIntent));
        assert!(matches!(
            failed.outcome,
            PersistOutcome::Failed(_) | PersistOutcome::Unconfirmed(_)
        ));
        let (saved, seen) = hooked(Hooks::default(), || {
            must_commit(worker.persist(&attempt, &AtomicBool::new(false)))
        });
        assert!(!seen
            .events
            .iter()
            .any(|e| matches!(e, AdviceJobPoint::DecodeStart { .. })));
        assert_eq!(wire.count(), 1);
        let actual = HistoryReader::new(&store)
            .read_advice(saved.trial(), &terminal.id)
            .unwrap();
        assert_eq!(actual.run, terminal);
        assert_eq!(actual.result, Some(result));
        assert_eq!(saved.trial().match_evidence.len(), 1);
        assert_eq!(
            HistoryReader::new(&store)
                .read_original(&saved.trial().input.audio.original)
                .unwrap(),
            original
        );
        let again = must_commit(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(again.trial().match_evidence, saved.trial().match_evidence);
        assert_eq!(wire.count(), 1);
    }
}
#[test]
fn bj04_advice_recover_and_recover_with_payload_prefer_terminal_over_interrupted() {
    for missing_payload in [true, false] {
        let (_temp, store, _original, saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let control = JobControl::new(1, 0);
        let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
        let claim = prepared_claim(&mut worker, &saved, &control, wire.clone());
        let started = worker.begin_advice(claim, &control).ok().unwrap();
        let completion = std::thread::spawn(move || dispatch_advice(started))
            .join()
            .unwrap();
        let run = completion.run().clone();
        let result = completion.result().unwrap().clone();
        let bytes = serde_json::to_vec(&result).unwrap();
        let operation = completion.operation().clone();
        let attempt = worker.advice_terminal_attempt(&completion).unwrap();
        let hooks = if missing_payload {
            Hooks {
                fail_history: Some(HistoryCheckpoint::AfterIntent),
                ..Hooks::default()
            }
        } else {
            Hooks {
                fail_progress: Some(ProgressCheckpoint::BeforePointer),
                ..Hooks::default()
            }
        };
        let (failed, seen) = hooked(hooks, || worker.persist(&attempt, &AtomicBool::new(false)));
        assert!(matches!(
            failed.outcome,
            PersistOutcome::Failed(_) | PersistOutcome::Unconfirmed(_)
        ));
        if missing_payload {
            assert!(seen.history.contains(&HistoryCheckpoint::AfterIntent));
        } else {
            assert!(seen.progress.contains(&ProgressCheckpoint::BeforePointer));
        }
        let plan = worker.inspect_interrupted(&run.trial, &run.id).unwrap();
        assert!(plan.candidates().iter().any(|c| c.operation == operation));
        assert_eq!(plan.candidate_run(&operation), Some(&run.id));
        let choice = if missing_payload {
            InterruptedChoice::RecoverWithPayload(operation.clone(), Arc::from(bytes))
        } else {
            InterruptedChoice::Recover(operation.clone())
        };
        let resolution = worker
            .confirm_interrupted(plan, choice, run.ended_at.unwrap())
            .unwrap();
        let saved = must_commit(worker.resolve_interrupted(
            &run.trial,
            &run.id,
            &resolution,
            &AtomicBool::new(false),
        ));
        let actual = HistoryReader::new(&store)
            .read_advice(saved.trial(), &run.id)
            .unwrap();
        assert_eq!(actual.run, run);
        assert_eq!(actual.result, Some(result));
        assert_eq!(saved.trial().match_evidence.len(), 1);
        assert_eq!(wire.count(), 1);
    }
}

#[test]
fn bj01_each_start_failure_prevents_dispatch_and_save_retry_cannot_send() {
    for fault in 0..4 {
        let (_temp, store, original, saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let control = JobControl::new(1, 0);
        let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
        let claim = prepared_claim(&mut worker, &saved, &control, wire.clone());
        let hooks = match fault {
            0 => Hooks {
                fail_event: Some(|p| matches!(p, AdviceJobPoint::BeforeSendingCommit)),
                ..Hooks::default()
            },
            1 => Hooks {
                fail_history: Some(HistoryCheckpoint::AfterIntent),
                ..Hooks::default()
            },
            2 => Hooks {
                fail_progress: Some(ProgressCheckpoint::BeforePointer),
                ..Hooks::default()
            },
            3 => Hooks {
                fail_worker: Some(jobs_tests::WorkerPoint::BeforeReadback),
                ..Hooks::default()
            },
            _ => unreachable!(),
        };
        let (outcome, seen) = hooked(hooks, || worker.begin_advice(claim, &control));
        match fault {
            0 => assert!(seen.events.contains(&AdviceJobPoint::BeforeSendingCommit)),
            1 => assert!(seen.history.contains(&HistoryCheckpoint::AfterIntent)),
            2 => assert!(seen.progress.contains(&ProgressCheckpoint::BeforePointer)),
            3 => assert!(seen
                .worker
                .contains(&jobs_tests::WorkerPoint::BeforeReadback)),
            _ => unreachable!(),
        }
        let stop = outcome
            .err()
            .expect("failed start must not issue StartedAdvice");
        assert_eq!(wire.count(), 0);
        if let Some(attempt) = stop.into_retry() {
            let _ = worker.persist(&attempt, &AtomicBool::new(false));
        }
        assert_eq!(wire.count(), 0);
        let current = worker.load_saved(saved.trial_id()).unwrap();
        assert_eq!(
            HistoryReader::new(&store)
                .read_original(&current.trial().input.audio.original)
                .unwrap(),
            original
        );
    }
}

#[test]
fn bj05_decode_stop_unknown_is_not_usable_advice_preparation() {
    let (_temp, store, original, saved) = saved_fixture();
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let control = JobControl::new(1, 0);
    let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
    let before = crate::store::i2_gate_tests::tree(&store.dir);
    let (outcome, seen) = hooked(
        Hooks {
            stop: Some((false, true)),
            ..Hooks::default()
        },
        || {
            worker.prepare_advice(
                &saved,
                &control,
                job_context(),
                wire_fixture::Store::configured(),
                wire.clone(),
            )
        },
    );
    assert!(
        seen.events.contains(&AdviceJobPoint::AfterDecode),
        "fixture must reach actual decoder completion"
    );
    let stop = outcome
        .err()
        .expect("missing stop proof cannot yield prepared consent");
    assert!(!stop.stopped());
    assert!(stop.cleanup_warning());
    assert_eq!(wire.count(), 0);
    assert_eq!(
        HistoryReader::new(&store)
            .read_original(&saved.trial().input.audio.original)
            .unwrap(),
        original
    );
    assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before);
}

#[test]
fn bj02_existing_exact_sending_receipt_cannot_issue_a_second_start_permission() {
    let (_temp, store, _original, saved) = saved_fixture();
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let control = JobControl::new(1, 0);
    let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
    let claim = prepared_claim(&mut worker, &saved, &control, wire.clone());
    let run_id = RunId::parse("55555555-5555-4555-8555-000000000081").unwrap();
    let start = OperationId::parse("33333333-3333-4333-8333-000000000081").unwrap();
    let terminal = OperationId::parse("33333333-3333-4333-8333-000000000082").unwrap();
    let run = claim.sending(run_id.clone(), advice_time()).unwrap();
    let request = FrozenHistoryRequest::new(
        HistoryMutation::AddAdviceRun {
            target: saved.target().clone(),
            run: run.clone(),
        },
        vec![],
    )
    .unwrap();
    let exact = worker.at_current(start.clone(), request).unwrap();
    let committed = must_commit(worker.persist(&exact, &AtomicBool::new(false)));
    let before = crate::store::i2_gate_tests::tree(&store.dir);
    let (outcome, _) = hooked(
        Hooks {
            ids: Some((run_id.clone(), start, terminal)),
            now: Some(advice_time()),
            ..Hooks::default()
        },
        || worker.begin_advice(claim, &control),
    );
    assert!(
        outcome.is_err(),
        "previous exact receipt is not a fresh start"
    );
    assert_eq!(wire.count(), 0);
    assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before);
    let current = worker.load_saved(saved.trial_id()).unwrap();
    assert_eq!(current.target(), committed.target());
    assert_eq!(
        HistoryReader::new(&store)
            .read_advice(current.trial(), &run_id)
            .unwrap()
            .run,
        run
    );
}

#[test]
fn bj06_interrupted_confirmation_rejects_replaced_run_and_new_terminal_candidate() {
    for publish_terminal in [true, false] {
        let (_temp, store, original, saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let (run, sending) = seed_advice(&mut worker, &saved);
        let plan = worker.inspect_interrupted(&run.trial, &run.id).unwrap();
        let resolution = worker
            .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, advice_time())
            .unwrap();
        let mut terminal = run.clone();
        terminal.state = AdviceRunState::Failed;
        terminal.send = SendCertainty::MayHaveBeenSent;
        terminal.ended_at = Some(advice_time());
        terminal.failure = Some(FailureCode {
            domain: FailureDomain::Advice,
            code: "network".into(),
        });
        let attempt = worker
            .freeze_mutation(
                HistoryMutation::AddAdviceRun {
                    target: sending.target().clone(),
                    run: terminal.clone(),
                },
                vec![],
            )
            .unwrap();
        if publish_terminal {
            must_commit(worker.persist(&attempt, &AtomicBool::new(false)));
        } else {
            let (failed, seen) = hooked(
                Hooks {
                    fail_history: Some(HistoryCheckpoint::AfterIntent),
                    ..Hooks::default()
                },
                || worker.persist(&attempt, &AtomicBool::new(false)),
            );
            assert!(seen.history.contains(&HistoryCheckpoint::AfterIntent));
            assert!(matches!(
                failed.outcome,
                PersistOutcome::Failed(_) | PersistOutcome::Unconfirmed(_)
            ));
        }
        let before = crate::store::i2_gate_tests::tree(&store.dir);
        let report =
            worker.resolve_interrupted(&run.trial, &run.id, &resolution, &AtomicBool::new(false));
        assert!(
            matches!(report.outcome, PersistOutcome::Failed(_)),
            "stale approval cannot overwrite a changed run/candidate"
        );
        assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before);
        let current = worker.load_saved(saved.trial_id()).unwrap();
        let actual = HistoryReader::new(&store)
            .read_advice(current.trial(), &run.id)
            .unwrap();
        assert_eq!(actual.run, if publish_terminal { terminal } else { run });
        assert_eq!(
            current.trial().match_evidence,
            sending.trial().match_evidence
        );
        assert_eq!(
            HistoryReader::new(&store)
                .read_original(&current.trial().input.audio.original)
                .unwrap(),
            original
        );
    }
}

#[test]
fn bj05_excess_retained_memory_and_full_history_quota_refuse_before_send() {
    let (_temp, store, original, saved) = saved_fixture();
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
    let before = crate::store::i2_gate_tests::tree(&store.dir);
    let outcome = worker.prepare_advice(
        &saved,
        &JobControl::new(1, 64 * 1024 * 1024 + 1),
        job_context(),
        wire_fixture::Store::configured(),
        wire.clone(),
    );
    assert!(outcome.is_err());
    assert_eq!(wire.count(), 0);
    assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before);
    let control = JobControl::new(1, 0);
    let claim = prepared_claim(&mut worker, &saved, &control, wire.clone());
    let retained = worker.quota().unwrap().retained_bytes;
    let (outcome, _) = hooked(
        Hooks {
            quota: Some(HistoryQuota {
                limit_bytes: retained,
            }),
            ..Hooks::default()
        },
        || worker.begin_advice(claim, &control),
    );
    assert!(outcome.is_err());
    assert_eq!(wire.count(), 0);
    assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before);
    assert_eq!(
        HistoryReader::new(&store)
            .read_original(&saved.trial().input.audio.original)
            .unwrap(),
        original
    );
}

#[test]
fn bj05_three_gp_rechecks_residual_work_and_counts_it_once_on_next_prepare() {
    const CAP: u64 = 64 * 1024 * 1024;
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tools/qwen-audio/tests/fixtures/formats/tone.3gp"
    ));
    for extra in [0u64, 1] {
        let (_temp, store, _first_original, _first_saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let audio = qwen_audio::AudioInput::decode(
            source.to_vec(),
            &tokio_util::sync::CancellationToken::new(),
        )
        .expect("synthetic 3GP fixture requires local decoder; do not skip");
        let metadata = DraftMetadata {
            source: SourceTag {
                host: "wordweave5".into(),
                id: "synthetic-j-3gp".into(),
                version: advice_sha(b"v1").as_str().into(),
            },
            reference: wire_fixture::REFERENCE.into(),
            origin: Origin::Imported,
            warnings: vec![],
            capture: CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: advice_sha(
                    br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                ),
            },
            claim: PracticeClaim::Reference,
        };
        let attempt = worker
            .freeze(SaveDraft::new(audio, metadata).unwrap())
            .unwrap();
        let saved = must_commit(worker.persist(&attempt, &AtomicBool::new(false)));
        let work = store.dir.join("audio-history/work");
        fs::create_dir_all(&work).unwrap();
        let residual = work.join("unrelated.keep");
        fs::write(&residual, b"").unwrap();
        let base = worker.quota().unwrap().retained_bytes;
        let observed_work = work.clone();
        let observed_residual = residual.clone();
        let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
        let (outcome, seen) = hooked(
            Hooks {
                on_event: Some(Box::new(move |point| {
                    if let AdviceJobPoint::BeforeCopy { bytes } = point {
                        assert_eq!(*bytes, source.len() as u64);
                        let copies: Vec<_> = fs::read_dir(&observed_work)
                            .unwrap()
                            .map(Result::unwrap)
                            .filter(|e| e.file_type().unwrap().is_dir())
                            .collect();
                        assert_eq!(
                            copies.len(),
                            1,
                            "owned copy directory exists before authorization"
                        );
                        assert_eq!(
                            fs::metadata(copies[0].path().join("input.3gp"))
                                .unwrap()
                                .len(),
                            0
                        );
                        fs::OpenOptions::new()
                            .write(true)
                            .open(&observed_residual)
                            .unwrap()
                            .set_len(CAP - bytes + extra)
                            .unwrap();
                    }
                })),
                ..Hooks::default()
            },
            || {
                worker.prepare_advice(
                    &saved,
                    &JobControl::new(1, 0),
                    job_context(),
                    wire_fixture::Store::configured(),
                    wire.clone(),
                )
            },
        );
        assert_eq!(
            seen.events
                .iter()
                .filter(|p| matches!(p, AdviceJobPoint::BeforeCopy { .. }))
                .count(),
            1
        );
        if extra == 0 {
            let prepared = outcome
                .ok()
                .expect("exact work boundary must permit fixed original preparation");
            assert!(!prepared.cleanup_warning);
            drop(prepared);
        } else {
            let failure = outcome
                .err()
                .expect("one-byte overflow must refuse the copy");
            assert!(failure.stopped());
            assert!(matches!(
                failure.cause,
                AdviceFailure::History(HistoryError {
                    kind: HistoryErrorKind::QuotaExceeded
                })
            ));
        }
        let residual_len = CAP - source.len() as u64 + extra;
        assert_eq!(fs::metadata(&residual).unwrap().len(), residual_len);
        assert_eq!(
            fs::read_dir(&work).unwrap().count(),
            1,
            "owned copy cleaned, unrelated residual preserved"
        );
        assert_eq!(worker.quota().unwrap().retained_bytes, base + residual_len);
        // The next attempt sees the actual residual once, not residual + a cached copy charge.
        let (again, observed) = hooked(Hooks::default(), || {
            worker.prepare_advice(
                &saved,
                &JobControl::new(2, 0),
                job_context(),
                wire_fixture::Store::configured(),
                wire.clone(),
            )
        });
        assert_eq!(
            observed
                .events
                .iter()
                .filter(|p| matches!(p, AdviceJobPoint::BeforeCopy { .. }))
                .count(),
            usize::from(extra == 0)
        );
        if extra == 0 {
            let prepared = again
                .ok()
                .expect("retained work exactly at the limit is counted once");
            assert!(!prepared.cleanup_warning);
            drop(prepared);
        } else {
            let failure = again
                .err()
                .expect("existing one-byte overflow must refuse preparation");
            assert!(failure.stopped());
            assert!(!failure.cleanup_warning());
            assert!(matches!(
                failure.cause,
                AdviceFailure::History(HistoryError {
                    kind: HistoryErrorKind::QuotaExceeded
                })
            ));
            assert!(!observed
                .events
                .iter()
                .any(|point| matches!(point, AdviceJobPoint::DecodeStart { .. })));
        }
        assert_eq!(fs::metadata(&residual).unwrap().len(), residual_len);
        assert_eq!(fs::read_dir(&work).unwrap().count(), 1);
        assert_eq!(worker.quota().unwrap().retained_bytes, base + residual_len);
        assert_eq!(wire.count(), 0);
        assert_eq!(
            worker
                .load_saved(saved.trial_id())
                .unwrap()
                .trial()
                .advice
                .len(),
            0
        );
        assert_eq!(
            HistoryReader::new(&store)
                .read_original(&saved.trial().input.audio.original)
                .unwrap(),
            source
        );
    }
}

// Directly exercises the guarded already-committed branch, without stale SavedTrial rejection.
#[test]
fn bj02_same_publication_commit_sending_is_fresh_once_and_idempotent_without_permission() {
    for finish_before_repeat in [false, true] {
        let (_temp, mut store, original, saved) = saved_fixture();
        let mut worker = HistoryWorker::for_store(&store).unwrap();
        let wire = wire_fixture::Wire::new(wire_fixture::Reply::Feedback(wire_fixture::ASSESSED));
        let claim = prepared_claim(&mut worker, &saved, &JobControl::new(1, 0), wire.clone());
        let run_id = RunId::parse("55555555-5555-4555-8555-000000000091").unwrap();
        let operation = OperationId::parse("33333333-3333-4333-8333-000000000091").unwrap();
        let run = claim.sending(run_id.clone(), advice_time()).unwrap();
        let request = FrozenHistoryRequest::new(
            HistoryMutation::AddAdviceRun {
                target: saved.target().clone(),
                run: run.clone(),
            },
            vec![],
        )
        .unwrap();
        let base = HistoryReader::new(&store)
            .read_snapshot(Some(saved.root()))
            .root
            .unwrap();
        let published = {
            let mut writer =
                HistoryWriter::new(&mut store, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
            let prepared = match writer
                .prepare(operation.clone(), Some(saved.root()), &request)
                .unwrap()
            {
                PrepareOutcome::Ready(value) => value,
                _ => panic!("fixture must reach first publication"),
            };
            match writer.publish(&prepared).unwrap() {
                PublishOutcome::Published(value) => value,
                _ => panic!("fixture publication must not already be committed"),
            }
        };
        assert_eq!(
            ProgressHistoryHead.read_current(&store).unwrap(),
            Some(saved.root().clone())
        );
        let writes = std::cell::Cell::new(0usize);
        let cancel = AtomicBool::new(false);
        let (first_outcome, first_fresh) = store
            .commit_sending(&published, &cancel, &crate::store::NoProgressFaults, || {
                writes.set(writes.get() + 1);
                Ok(())
            })
            .unwrap();
        assert!(
            first_fresh,
            "first clean write and readback must authorize fresh Sending"
        );
        let first = match first_outcome {
            crate::store::HistoryCommitOutcome::Committed(value) => value,
            _ => panic!("first operation must actually commit"),
        };
        assert_eq!(writes.get(), 1);
        assert_eq!(first.current, published.next);
        if finish_before_repeat {
            HistoryWriter::new(&mut store, &ProgressHistoryHead, HistoryQuota::v1())
                .unwrap()
                .finish(&first)
                .unwrap();
        }
        let before_repeat = crate::store::i2_gate_tests::tree(&store.dir);
        // Same PublishedHistory, not a new claim or target: no head preflight can mask this branch.
        let (second_outcome, second_fresh) = store
            .commit_sending(&published, &cancel, &crate::store::NoProgressFaults, || {
                writes.set(writes.get() + 1);
                Ok(())
            })
            .unwrap();
        assert!(
            !second_fresh,
            "guarded existing receipt must not reissue send permission"
        );
        let second = match second_outcome {
            crate::store::HistoryCommitOutcome::Committed(value) => value,
            _ => panic!("idempotent second call must report the same real commit"),
        };
        assert_eq!(second, first);
        assert_eq!(
            writes.get(),
            1,
            "second call must not invoke actual atomic publisher"
        );
        assert_eq!(crate::store::i2_gate_tests::tree(&store.dir), before_repeat);
        let current = worker.load_saved(saved.trial_id()).unwrap();
        assert_eq!(current.root(), &published.next);
        let snapshot = HistoryReader::new(&store).read_snapshot(Some(current.root()));
        let root = snapshot.root.unwrap();
        assert_eq!(root.revision, base.revision + 1);
        assert_eq!(root.receipts.len(), base.receipts.len() + 1);
        assert_eq!(root.receipts.get(&operation), Some(&first.receipt));
        assert_eq!(current.trial().advice.len(), 1);
        assert_eq!(current.trial().match_evidence, saved.trial().match_evidence);
        assert_eq!(
            HistoryReader::new(&store)
                .read_advice(current.trial(), &run_id)
                .unwrap()
                .run,
            run
        );
        assert_eq!(
            HistoryReader::new(&store)
                .read_original(&current.trial().input.audio.original)
                .unwrap(),
            original
        );
        assert_eq!(
            wire.count(),
            0,
            "commit test never dispatches the retained claim"
        );
        drop(claim);
    }
}
