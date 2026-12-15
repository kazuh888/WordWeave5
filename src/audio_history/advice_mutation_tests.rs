// Independent B-W advice persistence and recovery tests.
// Register as a child of store::i2_publication_authority_tests (see bw-draft-handoff.md).
// First two tests use existing APIs; subsequent tests require approved CompleteAdviceRun.
use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
struct StopAfterIntent(AtomicBool);
impl HistoryFaults for StopAfterIntent {
    fn check(&self, point: HistoryCheckpoint) -> Result<(), HistoryError> {
        if point == HistoryCheckpoint::AfterIntent {
            self.0.store(true, Ordering::SeqCst);
            Err(error(HistoryErrorKind::Io))
        } else {
            Ok(())
        }
    }
}
fn freeze(p: &Plan) -> FrozenHistoryRequest {
    FrozenHistoryRequest::from_exact(
        p.mutation_json.clone(),
        vec![Arc::<[u8]>::from(p.objects[0].clone())],
    )
    .unwrap()
}
#[test]
fn bw01_legacy_after_intent_missing_result_preserves_plan_and_is_read_only() {
    let mut f = Fixture::new();
    let (base, p) = advice_plan(&f); // Independent schema oracle, no production planner.
    f.head(Some(&base));
    assert!(
        p.trial.match_evidence.is_empty(),
        "old AddAdviceRun adds no evidence"
    );
    assert!(
        !f.path(&p.refs()[0]).exists(),
        "result must be initially absent"
    );
    let stop = StopAfterIntent(AtomicBool::new(false));
    let request = freeze(&p);
    let result = HistoryWriter::with_faults(
        &mut f.storage,
        &ProgressHistoryHead,
        HistoryQuota::v1(),
        &stop,
    )
    .unwrap()
    .prepare(p.operation.clone(), Some(&base), &request);
    assert!(
        stop.0.load(Ordering::SeqCst),
        "fixture reached real AfterIntent"
    );
    assert!(matches!(
        result,
        Err(HistoryError {
            kind: HistoryErrorKind::Io
        })
    ));
    let intent_bytes = fs::read(f.intent_path(&p.operation)).unwrap();
    let intent: Value = serde_json::from_slice(&intent_bytes).unwrap();
    assert_eq!(
        intent,
        p.intent(),
        "legacy operation, hash, root and ordered objects"
    );
    let before = f.ledger();
    // A fresh writer reopens disk intent; there is no in-memory plan authority.
    let writer =
        HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
    let view = writer.recover(None);
    assert_eq!(view.candidates.len(), 1);
    assert_eq!(view.candidates[0].state, RecoveryState::PayloadMissing);
    assert!(writer.read_recovery_request(&p.operation, vec![]).is_err());
    let recovered = writer
        .read_recovery_request(&p.operation, vec![Arc::<[u8]>::from(p.objects[0].clone())])
        .unwrap();
    assert_eq!(recovered.mutation_json(), p.mutation_json);
    assert_eq!(recovered.request_hash(), request.request_hash());
    drop(writer);
    assert_eq!(
        ProgressHistoryHead.read_current(&f.storage).unwrap(),
        Some(base)
    );
    assert!(
        f.ledger() == before,
        "classification/reconstruction must not publish or alter disk"
    );
}
#[test]
fn bw02_legacy_resume_rejects_wrong_payload_and_keeps_exact_intent() {
    let mut f = Fixture::new();
    let (base, p) = advice_plan(&f);
    f.head(Some(&base));
    let stop = StopAfterIntent(AtomicBool::new(false));
    let request = freeze(&p);
    assert!(HistoryWriter::with_faults(
        &mut f.storage,
        &ProgressHistoryHead,
        HistoryQuota::v1(),
        &stop
    )
    .unwrap()
    .prepare(p.operation.clone(), Some(&base), &request)
    .is_err());
    assert!(stop.0.load(Ordering::SeqCst));
    let before = f.ledger();
    {
        let writer =
            HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        assert!(writer
            .read_recovery_request(
                &p.operation,
                vec![Arc::<[u8]>::from(b"synthetic wrong result".as_slice())]
            )
            .is_err());
    }
    assert!(f.ledger() == before);
    {
        let mut writer =
            HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        let exact = writer
            .read_recovery_request(&p.operation, vec![Arc::<[u8]>::from(p.objects[0].clone())])
            .unwrap();
        assert!(matches!(
            writer.resume(&p.operation, &exact).unwrap(),
            PrepareOutcome::Ready(_)
        ));
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(f.intent_path(&p.operation)).unwrap()).unwrap(),
        p.intent()
    );
    assert_eq!(
        ProgressHistoryHead.read_current(&f.storage).unwrap(),
        Some(base)
    );
    assert!(
        !f.path(&p.refs()[0]).exists(),
        "resume prepare alone does not publish payload"
    );
}

// New CompleteAdviceRun contract. Compile requires the approved new variant.
// All expected documents are built here; product planning never constructs the oracle.
#[derive(Clone, Copy, Debug)]
enum CompleteClass {
    Assessed,
    Mismatch,
    Unassessable,
}
const COMPLETE_CLASSES: [CompleteClass; 3] = [
    CompleteClass::Assessed,
    CompleteClass::Mismatch,
    CompleteClass::Unassessable,
];
fn advice_id(n: u64) -> RunId {
    RunId::parse(&format!("55555555-5555-4555-8555-{n:012x}")).unwrap()
}
fn completion_fields(
    class: CompleteClass,
    id: &RunId,
) -> (AdviceRunState, AdviceResult, MatchEvidence) {
    let mut result = advice_result();
    match class {
        CompleteClass::Assessed => (
            AdviceRunState::Assessed,
            result,
            MatchEvidence::AiAssessed { run: id.clone() },
        ),
        CompleteClass::Mismatch => {
            result.assessment = AdviceAssessment::ReferenceMismatch;
            result.heard_text = Some("A different synthetic sentence.".into());
            result.summary = "Synthetic reference mismatch".into();
            (
                AdviceRunState::ReferenceMismatch,
                result,
                MatchEvidence::AiMismatch { run: id.clone() },
            )
        }
        CompleteClass::Unassessable => {
            result.assessment = AdviceAssessment::Unassessable;
            result.heard_text = None;
            result.summary = "Synthetic unassessable".into();
            result.unassessable_reason = Some("Synthetic silence".into());
            (
                AdviceRunState::Unassessable,
                result,
                MatchEvidence::AiUnassessable { run: id.clone() },
            )
        }
    }
}
struct CompleteCase {
    base: RootRef,
    before: TrialRevision,
    neighbor: TrialRevision,
    run: AdviceRun,
    result: AdviceResult,
    prior: AdviceRun,
    prior_result: AdviceResult,
    evidence: MatchEvidence,
    plan: Plan,
    preserved: Vec<(PathBuf, Vec<u8>)>,
}
fn new_complete_case(class: CompleteClass) -> (Fixture, CompleteCase) {
    let f = Fixture::new();
    let mut before = trial(1);
    let neighbor = trial(2);
    let sending = AdviceRun {
        schema_version: 1,
        id: advice_id(21),
        trial: before.id.clone(),
        audio: before.input.audio.original.sha256.clone(),
        reference: before.input.reference.sha256.clone(),
        confirmed_at: at(),
        confirmation: digest(b"fixed visible synthetic confirmation"),
        destination: digest(b"https://synthetic.example.invalid")
            .as_str()
            .to_owned(),
        versions: AdviceVersions {
            provider: "synthetic-provider-1".into(),
            prompt: "1".into(),
            parser: "1".into(),
        },
        state: AdviceRunState::Sending,
        send: SendCertainty::NotSent,
        started_at: at(),
        ended_at: None,
        result: None,
        failure: None,
    };
    let mut prior = sending.clone();
    prior.id = advice_id(20);
    let (prior_state, prior_result, prior_evidence) =
        completion_fields(CompleteClass::Mismatch, &prior.id);
    prior.state = prior_state;
    prior.send = SendCertainty::ResponseReceived;
    prior.ended_at = Some(at());
    prior.result = Some(f.put(&prior_result));
    before.advice.insert(prior.id.clone(), f.put(&prior));
    before.advice.insert(sending.id.clone(), f.put(&sending));
    before.match_evidence = vec![
        prior_evidence,
        MatchEvidence::HumanConfirmed {
            at: at(),
            audio: before.input.audio.original.sha256.clone(),
            reference: before.input.reference.sha256.clone(),
        },
    ];
    let (root, base) = f.seed(&[before.clone(), neighbor.clone()]);
    f.head(Some(&base));
    let mut run = sending;
    let (state, mut result, evidence) = completion_fields(class, &run.id);
    result.summary = format!("Current synthetic run: {class:?}"); // Distinct from prior mismatch payload.
    let payload = serde_json::to_vec(&result).unwrap();
    run.state = state;
    run.send = SendCertainty::ResponseReceived;
    run.ended_at = Some(at());
    run.result = Some(blob(&payload));
    let mutation = HistoryMutation::CompleteAdviceRun {
        target: target(&before),
        run: run.clone(),
    };
    let mut next = before.clone();
    next.revision += 1;
    next.previous = Some(target(&before).expected);
    next.advice
        .insert(run.id.clone(), blob(&serde_json::to_vec(&run).unwrap()));
    next.match_evidence.push(evidence.clone());
    let plan = Plan::update(
        next,
        &root,
        base.clone(),
        op(21),
        mutation,
        vec![payload, serde_json::to_vec(&run).unwrap()],
    );
    assert!(
        !f.path(&plan.refs()[0]).exists(),
        "new result must not already be stored"
    );
    let assets = f.history().join("assets");
    let preserved = f
        .ledger()
        .into_iter()
        .filter(|(path,_)|
        // tree() returns paths relative to Temp root. Preserve all prior immutable objects
        // plus unrelated sentinels, not the intentionally mutable progress head.
        (f.temp.root.join(path).starts_with(&assets) && f.temp.root.join(path).is_file())
        || path==Path::new("neighbor") || path==Path::new("host/keep.wav"))
        .map(|(path, bytes)| (f.temp.root.join(path), bytes))
        .collect();
    let case = CompleteCase {
        base,
        before,
        neighbor,
        run,
        result,
        prior,
        prior_result,
        evidence,
        plan,
        preserved,
    };
    assert!(
        !case.preserved.is_empty(),
        "fixture must preserve real baseline bytes"
    );
    (f, case)
}
fn reopen_fixture(f: Fixture) -> Fixture {
    let Fixture { storage, temp } = f;
    let path = storage.dir.clone();
    drop(storage); // Release the real Storage lock before opening the same isolated directory.
    Fixture {
        storage: Storage::at(path).expect("reopen isolated storage"),
        temp,
    }
}
fn assert_complete_view(storage: &Storage, c: &CompleteCase, completed: bool) {
    let current = ProgressHistoryHead.read_current(storage).unwrap();
    assert_eq!(
        current,
        Some(if completed {
            c.plan.root_ref()
        } else {
            c.base.clone()
        })
    );
    let reader = HistoryReader::new(storage);
    let view = reader.read_snapshot(current.as_ref());
    assert!(view.diagnostics.is_empty());
    assert_eq!(view.trials.len(), 2);
    let document = &view
        .trials
        .iter()
        .find(|t| t.document.id == c.before.id)
        .unwrap()
        .document;
    assert_eq!(document, if completed { &c.plan.trial } else { &c.before });
    assert_eq!(
        view.trials
            .iter()
            .find(|t| t.document.id == c.neighbor.id)
            .unwrap()
            .document,
        c.neighbor
    );
    let advice = reader.read_advice(document, &c.run.id).unwrap();
    if completed {
        assert_eq!(advice.run, c.run);
        assert_eq!(advice.result.as_ref(), Some(&c.result));
        assert_eq!(
            document
                .match_evidence
                .iter()
                .filter(|e| **e == c.evidence)
                .count(),
            1
        );
    } else {
        assert_eq!(advice.run.state, AdviceRunState::Sending);
        assert!(advice.result.is_none());
        assert!(!document.match_evidence.contains(&c.evidence));
    }
    let old = reader.read_advice(document, &c.prior.id).unwrap();
    assert_eq!(old.run, c.prior);
    assert_eq!(old.result.as_ref(), Some(&c.prior_result));
    assert_eq!(
        &document.match_evidence[..c.before.match_evidence.len()],
        c.before.match_evidence.as_slice()
    );
    assert_eq!(
        reader
            .read_original(&document.input.audio.original)
            .unwrap(),
        wav(c.before.id.as_str().as_bytes()[35])
    );
    for (path, bytes) in &c.preserved {
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }
}
fn assert_exact_complete_intent(f: &Fixture, c: &CompleteCase) {
    let raw = fs::read(f.intent_path(&c.plan.operation)).unwrap();
    let actual: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        actual,
        c.plan.intent(),
        "independent root and ORDERED object refs"
    );
}
fn commit_complete_and_check(f: &mut Fixture, c: &CompleteCase, published: &PublishedHistory) {
    assert_eq!(published, &c.plan.publication());
    assert_complete_view(&f.storage, c, false);
    let committed = match f.storage.commit_history(published, None).unwrap() {
        crate::store::HistoryCommitOutcome::Committed(value) => value,
        crate::store::HistoryCommitOutcome::CancelledBeforeCommit => {
            panic!("unexpected cancellation")
        }
    };
    assert_eq!(committed.current, c.plan.root_ref());
    assert_complete_view(&f.storage, c, true);
    {
        let mut writer =
            HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        assert_eq!(writer.confirm_committed(published).unwrap(), committed);
        writer.finish(&committed).unwrap();
    }
    assert_complete_view(&f.storage, c, true);
}
#[test]
fn bw03_complete_three_classes_publish_result_and_evidence_only_at_real_commit() {
    for class in COMPLETE_CLASSES {
        let (mut f, c) = new_complete_case(class);
        assert_complete_view(&f.storage, &c, false);
        let request = freeze(&c.plan);
        let published = {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let prepared = match writer
                .prepare(c.plan.operation.clone(), Some(&c.base), &request)
                .unwrap()
            {
                PrepareOutcome::Ready(value) => value,
                _ => panic!("fresh operation must prepare"),
            };
            assert_complete_view(writer.storage, &c, false);
            match writer.publish(&prepared).unwrap() {
                PublishOutcome::Published(value) => value,
                _ => panic!("fresh operation must publish"),
            }
        };
        assert_exact_complete_intent(&f, &c);
        f = reopen_fixture(f);
        assert_complete_view(&f.storage, &c, false); // Objects on disk alone are not visible history.
        commit_complete_and_check(&mut f, &c, &published);
        f = reopen_fixture(f);
        assert_complete_view(&f.storage, &c, true);
        let before = f.ledger();
        {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            assert!(matches!(
                writer
                    .prepare(c.plan.operation.clone(), Some(&c.base), &request)
                    .unwrap(),
                PrepareOutcome::AlreadyCommitted(_)
            ));
        }
        assert!(
            f.ledger() == before,
            "same operation does not append evidence or rewrite saved data"
        );
        assert_complete_view(&f.storage, &c, true);
    }
}
#[test]
fn bw04_complete_three_classes_missing_payload_reopen_and_same_operation_resume() {
    for class in COMPLETE_CLASSES {
        let (mut f, c) = new_complete_case(class);
        let stop = StopAfterIntent(AtomicBool::new(false));
        let request = freeze(&c.plan);
        let prepared = HistoryWriter::with_faults(
            &mut f.storage,
            &ProgressHistoryHead,
            HistoryQuota::v1(),
            &stop,
        )
        .unwrap()
        .prepare(c.plan.operation.clone(), Some(&c.base), &request);
        assert!(
            stop.0.load(Ordering::SeqCst),
            "fixture must reach actual AfterIntent"
        );
        assert!(matches!(
            prepared,
            Err(HistoryError {
                kind: HistoryErrorKind::Io
            })
        ));
        assert_exact_complete_intent(&f, &c);
        assert!(!f.path(&c.plan.refs()[0]).exists());
        f = reopen_fixture(f);
        let before = f.ledger();
        {
            let writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let recovery = writer.recover(None);
            assert_eq!(recovery.candidates.len(), 1);
            assert_eq!(recovery.candidates[0].state, RecoveryState::PayloadMissing);
            assert!(writer
                .read_recovery_request(&c.plan.operation, vec![])
                .is_err());
            // Valid but different classification payload is a stronger negative than malformed JSON.
            let mut wrong = c.result.clone();
            wrong.summary = "Different synthetic payload".into();
            assert!(writer
                .read_recovery_request(
                    &c.plan.operation,
                    vec![Arc::<[u8]>::from(serde_json::to_vec(&wrong).unwrap())]
                )
                .is_err());
        }
        assert!(
            f.ledger() == before,
            "missing/wrong-payload inspection is read-only"
        );
        assert_complete_view(&f.storage, &c, false);
        let published = {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let exact = writer
                .read_recovery_request(
                    &c.plan.operation,
                    vec![Arc::<[u8]>::from(c.plan.objects[0].clone())],
                )
                .unwrap();
            assert_eq!(exact.request_hash(), request.request_hash());
            assert_eq!(exact.mutation_json(), c.plan.mutation_json);
            let prepared = match writer.resume(&c.plan.operation, &exact).unwrap() {
                PrepareOutcome::Ready(value) => value,
                _ => panic!("same missing-payload operation resumes"),
            };
            assert_complete_view(writer.storage, &c, false);
            match writer.publish(&prepared).unwrap() {
                PublishOutcome::Published(value) => value,
                _ => panic!("resumed operation publishes"),
            }
        };
        assert_exact_complete_intent(&f, &c);
        assert_complete_view(&f.storage, &c, false);
        f = reopen_fixture(f);
        commit_complete_and_check(&mut f, &c, &published);
        f = reopen_fixture(f);
        assert_complete_view(&f.storage, &c, true);
    }
}
#[test]
fn bw07_complete_cancel_before_commit_keeps_sending_and_retry_adds_one_evidence() {
    for class in COMPLETE_CLASSES {
        let (mut f, c) = new_complete_case(class);
        let request = freeze(&c.plan);
        let published = {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let prepared = match writer
                .prepare(c.plan.operation.clone(), Some(&c.base), &request)
                .unwrap()
            {
                PrepareOutcome::Ready(value) => value,
                _ => panic!("fresh operation"),
            };
            match writer.publish(&prepared).unwrap() {
                PublishOutcome::Published(value) => value,
                _ => panic!("fresh publication"),
            }
        };
        let cancel = AtomicBool::new(true);
        assert_eq!(
            f.storage.commit_history(&published, Some(&cancel)).unwrap(),
            crate::store::HistoryCommitOutcome::CancelledBeforeCommit
        );
        f = reopen_fixture(f);
        assert_complete_view(&f.storage, &c, false);
        assert_exact_complete_intent(&f, &c);
        commit_complete_and_check(&mut f, &c, &published);
        f = reopen_fixture(f);
        assert_complete_view(&f.storage, &c, true);
    }
}

#[test]
fn bw05_invalid_advice_payload_is_rejected_and_never_classified_as_missing() {
    for kind in 0..4 {
        let (mut f, c) = new_complete_case(CompleteClass::Assessed);
        // Initialize writer-owned directories before the no-mutation baseline.
        drop(HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap());
        let mut result = c.result.clone();
        match kind {
            0 => {
                result.assessment = AdviceAssessment::Unassessable;
                result.heard_text = None;
                result.unassessable_reason = Some("Synthetic silence".into());
            }
            1 => result.improvements.push(AdviceImprovement {
                reference_excerpt: "ABSENT_FROM_FIXED_REFERENCE".into(),
                observation: "Synthetic observation".into(),
                practice: "Synthetic practice".into(),
            }),
            _ => {}
        }
        let payload = if kind == 2 {
            b"{malformed synthetic JSON".to_vec()
        } else {
            serde_json::to_vec(&result).unwrap()
        };
        let mut run = c.run.clone();
        run.result = Some(blob(&payload)); // Content hash agrees for semantic/JSON failures.
        let mutation = HistoryMutation::CompleteAdviceRun {
            target: target(&c.before),
            run: run.clone(),
        };
        let base_root = HistoryReader::new(&f.storage)
            .read_snapshot(Some(&c.base))
            .root
            .unwrap();
        let mut next = c.before.clone();
        next.revision += 1;
        next.previous = Some(target(&c.before).expected);
        next.advice
            .insert(run.id.clone(), blob(&serde_json::to_vec(&run).unwrap()));
        next.match_evidence.push(c.evidence.clone());
        let plan = Plan::update(
            next,
            &base_root,
            c.base.clone(),
            op(21),
            mutation.clone(),
            vec![payload.clone(), serde_json::to_vec(&run).unwrap()],
        );
        if kind < 3 {
            let request =
                FrozenHistoryRequest::new(mutation, vec![Arc::<[u8]>::from(payload.clone())])
                    .unwrap();
            let before = f.ledger();
            let err = HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                .unwrap()
                .prepare(plan.operation.clone(), Some(&c.base), &request)
                .err()
                .expect("hash-valid malformed/semantically invalid result must reject");
            assert_ne!(err.kind, HistoryErrorKind::MissingObject);
            assert!(
                f.ledger() == before,
                "invalid result must not publish an intent or objects"
            );
        }
        // Explicit damaged recovery fixture: complete independent intent, result exists,
        // but its contents are invalid. No production planner creates the expectation.
        f.intent(&plan.operation, &plan.intent());
        let reference = run.result.as_ref().unwrap();
        if kind == 3 {
            let mut wrong = payload.clone();
            wrong[0] ^= 1;
            assert_ne!(
                blob(&wrong),
                *reference,
                "fixture must really corrupt the stored hash"
            );
            fs::create_dir_all(f.path(reference).parent().unwrap()).unwrap();
            fs::write(f.path(reference), wrong).unwrap();
        } else {
            assert_eq!(f.put_bytes(&payload), *reference);
        }
        f = reopen_fixture(f);
        let before = f.ledger();
        {
            let writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let recovery = writer.recover(None);
            assert_eq!(recovery.candidates.len(), 1);
            assert_eq!(recovery.candidates[0].state, RecoveryState::Damaged);
            assert!(writer
                .read_recovery_request(&plan.operation, vec![])
                .is_err());
        }
        assert!(
            f.ledger() == before,
            "damaged recovery inspection must preserve every byte"
        );
        assert_complete_view(&f.storage, &c, false);
    }
}

#[test]
fn bw06_failed_and_interrupted_reject_complete_but_legacy_add_preserves_evidence() {
    for state in [AdviceRunState::Failed, AdviceRunState::Interrupted] {
        let (mut f, c) = new_complete_case(CompleteClass::Assessed);
        let mut run = c.run.clone();
        run.state = state;
        run.send = SendCertainty::MayHaveBeenSent;
        run.result = None;
        run.failure = Some(FailureCode {
            domain: FailureDomain::Advice,
            code: if state == AdviceRunState::Interrupted {
                "interrupted"
            } else {
                "network"
            }
            .into(),
        });
        let before = f.ledger();
        assert!(
            FrozenHistoryRequest::new(
                HistoryMutation::CompleteAdviceRun {
                    target: target(&c.before),
                    run: run.clone(),
                },
                vec![]
            )
            .is_err(),
            "CompleteAdviceRun is successful-results-only"
        );
        assert!(f.ledger() == before);
        let mutation = HistoryMutation::AddAdviceRun {
            target: target(&c.before),
            run: run.clone(),
        };
        let request = FrozenHistoryRequest::new(mutation.clone(), vec![]).unwrap();
        let base_root = HistoryReader::new(&f.storage)
            .read_snapshot(Some(&c.base))
            .root
            .unwrap();
        let mut expected = c.before.clone();
        expected.revision += 1;
        expected.previous = Some(target(&c.before).expected);
        expected
            .advice
            .insert(run.id.clone(), blob(&serde_json::to_vec(&run).unwrap()));
        let plan = Plan::update(
            expected.clone(),
            &base_root,
            c.base.clone(),
            op(21),
            mutation,
            vec![serde_json::to_vec(&run).unwrap()],
        );
        let published = {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let prepared = match writer
                .prepare(plan.operation.clone(), Some(&c.base), &request)
                .unwrap()
            {
                PrepareOutcome::Ready(value) => value,
                _ => panic!("new legacy failure must prepare"),
            };
            match writer.publish(&prepared).unwrap() {
                PublishOutcome::Published(value) => value,
                _ => panic!("new legacy failure must publish"),
            }
        };
        assert_eq!(published, plan.publication());
        assert_complete_view(&f.storage, &c, false);
        let committed = match f.storage.commit_history(&published, None).unwrap() {
            crate::store::HistoryCommitOutcome::Committed(value) => value,
            _ => panic!("legacy failure must commit"),
        };
        f = reopen_fixture(f);
        let current = ProgressHistoryHead.read_current(&f.storage).unwrap();
        assert_eq!(current, Some(plan.root_ref()));
        let reader = HistoryReader::new(&f.storage);
        let view = reader.read_snapshot(current.as_ref());
        assert!(view.diagnostics.is_empty());
        let actual = &view
            .trials
            .iter()
            .find(|t| t.document.id == expected.id)
            .unwrap()
            .document;
        assert_eq!(actual, &expected);
        assert_eq!(
            actual.match_evidence, c.before.match_evidence,
            "failed/interrupted adds zero evidence"
        );
        let advice = reader.read_advice(actual, &run.id).unwrap();
        assert_eq!(advice.run, run);
        assert!(advice.result.is_none());
        assert_eq!(
            reader.read_advice(actual, &c.prior.id).unwrap().result,
            Some(c.prior_result.clone())
        );
        for (path, bytes) in &c.preserved {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
        {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            writer.finish(&committed).unwrap();
            assert!(matches!(
                writer
                    .prepare(plan.operation.clone(), Some(&c.base), &request)
                    .unwrap(),
                PrepareOutcome::AlreadyCommitted(_)
            ));
        }
    }
}
