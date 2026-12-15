// Independent B-C send-gate tests using existing local fixtures.
// Existing GatedTransport/SendGate + actual evaluate parser, synthetic transport boundary only.
use super::*;
use c0_fixture::{Reply, Wire};
fn gated(wire: Arc<Wire>, gate: Arc<Mutex<SendGate>>) -> Arc<dyn Transport> {
    Arc::new(GatedTransport { inner: wire, gate })
}
#[tokio::test]
async fn bc01_same_gate_sequential_evaluations_enter_inner_transport_at_most_once() {
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let gate = Arc::new(Mutex::new(SendGate::default()));
    let transport = gated(wire.clone(), gate.clone());
    qwen_audio::evaluate(
        c0_fixture::snapshot(),
        transport.clone(),
        CancellationToken::new(),
    )
    .await
    .expect("valid synthetic first result");
    assert_eq!(wire.count(), 1);
    let second =
        qwen_audio::evaluate(c0_fixture::snapshot(), transport, CancellationToken::new()).await;
    assert_eq!(
        wire.count(),
        1,
        "same consumed gate must reject BEFORE inner send"
    );
    assert!(second.is_err());
    assert!(gate.lock().unwrap().started);
}
#[tokio::test]
async fn bc02_same_gate_concurrent_evaluations_enter_inner_transport_at_most_once() {
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let gate = Arc::new(Mutex::new(SendGate::default()));
    let transport = gated(wire.clone(), gate.clone());
    let (a, b) = tokio::join!(
        qwen_audio::evaluate(
            c0_fixture::snapshot(),
            transport.clone(),
            CancellationToken::new()
        ),
        qwen_audio::evaluate(c0_fixture::snapshot(), transport, CancellationToken::new())
    );
    assert_eq!(wire.count(), 1, "lock must make started check/set atomic");
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert!(gate.lock().unwrap().started);
}
#[tokio::test]
async fn bc03_gate_cancelled_before_dispatch_never_enters_inner_transport() {
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let gate = Arc::new(Mutex::new(SendGate {
        cancelled: true,
        started: false,
    }));
    let result = qwen_audio::evaluate(
        c0_fixture::snapshot(),
        gated(wire.clone(), gate.clone()),
        CancellationToken::new(),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(wire.count(), 0);
    assert!(!gate.lock().unwrap().started);
    // Do not derive saved-run certainty from evaluate's generic Network error.
    // Saved path must map actual started=false to NotSent (BC09 procedure).
}
#[tokio::test]
async fn bc04_cancelling_consumed_gate_cannot_make_it_reusable() {
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let gate = Arc::new(Mutex::new(SendGate::default()));
    let transport = gated(wire.clone(), gate.clone());
    qwen_audio::evaluate(
        c0_fixture::snapshot(),
        transport.clone(),
        CancellationToken::new(),
    )
    .await
    .expect("valid first result");
    gate.lock().unwrap().cancelled = true;
    let again =
        qwen_audio::evaluate(c0_fixture::snapshot(), transport, CancellationToken::new()).await;
    assert!(again.is_err());
    assert_eq!(wire.count(), 1);
    let gate = gate.lock().unwrap();
    assert!(gate.started && gate.cancelled);
}

// Existing first four tests already import super::*, Reply, Wire.
use super::saved::*;
use crate::audio_history::{
    jobs::{DraftMetadata, HistoryWorker, PersistOutcome, SaveDraft, SavedTrial},
    AdviceRunState, CaptureProfile, Origin, PracticeClaim, RecordedAt, RunId, SendCertainty,
    Sha256, SourceTag,
};
use crate::store::{Progress, Storage};
use std::sync::atomic::AtomicUsize;
struct SavedFixture {
    storage: Storage,
    saved: SavedTrial,
    original: Vec<u8>,
    _temp: crate::store::i2_gate_tests::Temp,
}
fn sha(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&crate::assets::sha256(bytes).unwrap()).unwrap()
}
fn context() -> AdviceContext {
    AdviceContext {
        input_generation: 1,
        connection_generation: 1,
        editing: false,
    }
}
impl SavedFixture {
    fn new() -> Self {
        let temp = crate::store::i2_gate_tests::Temp::new();
        let storage = Storage::at(temp.root.join("host")).unwrap();
        storage.save_progress(&Progress::default()).unwrap();
        let original = c0_fixture::audio();
        let metadata = DraftMetadata {
            source: SourceTag {
                host: "wordweave5".into(),
                id: "synthetic-bc".into(),
                version: sha(b"lesson1").as_str().into(),
            },
            reference: c0_fixture::REFERENCE.into(),
            origin: Origin::Imported,
            warnings: vec![],
            capture: CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: sha(br#"{"device":null,"distance":null,"gain":null,"environment":null}"#),
            },
            claim: PracticeClaim::Reference,
        };
        let mut worker = HistoryWorker::for_store(&storage).unwrap();
        let attempt = worker
            .freeze(SaveDraft::new(AudioInput::parse(original.clone()).unwrap(), metadata).unwrap())
            .unwrap();
        let saved = match worker.persist(&attempt, &AtomicBool::new(false)).outcome {
            PersistOutcome::Committed(value) => value,
            _ => panic!("fixture must commit actual saved trial"),
        };
        drop(worker);
        Self {
            storage,
            saved,
            original,
            _temp: temp,
        }
    }
    fn prepare(&self, store: Arc<c0_fixture::Store>, wire: Arc<Wire>) -> PreparedAdvice {
        PreparedAdvice::prepare(
            self.saved.clone(),
            AudioInput::parse(self.original.clone()).unwrap(),
            context(),
            store,
            wire,
        )
        .expect("saved synthetic preparation")
    }
    fn assert_original(&self) {
        assert_eq!(
            crate::audio_history::HistoryReader::new(&self.storage)
                .read_original(&self.saved.trial().input.audio.original)
                .unwrap(),
            self.original
        );
    }
}
fn claim(f: &SavedFixture, store: Arc<c0_fixture::Store>, wire: Arc<Wire>) -> AdviceClaim {
    let mut prepared = f.prepare(store, wire);
    let id = prepared.preview().unwrap().id;
    prepared
        .claim_advice(id, &f.saved, context())
        .ok()
        .expect("valid fresh claim")
}
#[test]
fn bc05_saved_claim_rejects_stale_context_ids_editing_and_invalidation_without_send() {
    let f = SavedFixture::new();
    for kind in 0..9 {
        let store = c0_fixture::Store::configured();
        let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
        let mut prepared = f.prepare(store, wire.clone());
        let mut id = prepared.preview().unwrap().id;
        let mut current = context();
        match kind {
            0 => id.owner += 1,
            1 => id.generation += 1,
            2 => id.serial += 1,
            3 => current.input_generation += 1,
            4 => current.connection_generation += 1,
            5 => current.editing = true,
            6 => prepared.invalidate(),
            7 => current.input_generation = 0,
            8 => current.connection_generation = u64::MAX,
            _ => unreachable!(),
        }
        assert!(prepared.claim_advice(id, &f.saved, current).is_err());
        assert_eq!(wire.count(), 0);
        f.assert_original();
    }
}
#[test]
fn bc07_saved_editing_rejection_preserves_preview_but_successful_claim_consumes_it() {
    let f = SavedFixture::new();
    let store = c0_fixture::Store::configured();
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let mut prepared = f.prepare(store, wire.clone());
    let id = prepared.preview().unwrap().id;
    assert!(prepared
        .claim_advice(
            id,
            &f.saved,
            AdviceContext {
                editing: true,
                ..context()
            }
        )
        .is_err());
    assert_eq!(prepared.preview().unwrap().id, id);
    let claim = prepared
        .claim_advice(id, &f.saved, context())
        .ok()
        .expect("editing alone did not consume permission");
    assert!(prepared.preview().is_none() && prepared.audio().is_none());
    assert!(prepared.claim_advice(id, &f.saved, context()).is_err());
    drop(claim);
    assert_eq!(wire.count(), 0);
    f.assert_original();
}
#[test]
fn bc06_saved_dispatch_rereads_same_store_at_last_boundary_and_never_sends_stale_key() {
    for kind in 0..4 {
        let f = SavedFixture::new();
        let store = c0_fixture::Store::configured();
        let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
        let mut claim = claim(&f, store.clone(), wire.clone());
        let control = claim.control();
        let loads = store.loads.load(Ordering::SeqCst);
        let same_store = store.clone();
        let reached = Arc::new(AtomicUsize::new(0));
        let seen = reached.clone();
        claim.observe(Arc::new(move |p| {
            if p == AdvicePoint::BeforeCredentialReload {
                seen.fetch_add(1, Ordering::SeqCst);
                match kind {
                    0 => {
                        *same_store.value.lock().unwrap() = Some(Connection::new(
                            ApiHost::parse(c0_fixture::HOST).unwrap(),
                            ApiKey::new("synthetic-replaced-key".into()).unwrap(),
                        ))
                    }
                    1 => {
                        *same_store.value.lock().unwrap() = Some(Connection::new(
                            ApiHost::parse(c0_fixture::OTHER_HOST).unwrap(),
                            ApiKey::new("synthetic-new-destination-key".into()).unwrap(),
                        ))
                    }
                    2 => *same_store.value.lock().unwrap() = None,
                    3 => same_store.fail_load.store(true, Ordering::SeqCst),
                    _ => unreachable!(),
                }
            }
        }));
        let reply = std::thread::spawn(move || claim.dispatch_worker())
            .join()
            .unwrap();
        assert_eq!(
            reached.load(Ordering::SeqCst),
            1,
            "fixture final reload hit"
        );
        assert!(store.loads.load(Ordering::SeqCst) > loads);
        let error = reply.result.err().expect("changed credentials must reject");
        assert_eq!(
            error.code(),
            if kind == 3 {
                ErrorCode::CredentialRead
            } else {
                ErrorCode::InvalidKey
            }
        );
        assert_eq!(error.disposition(), SendDisposition::NotSent);
        assert!(!reply.started && !control.started());
        assert_eq!(wire.count(), 0);
        f.assert_original();
    }
}
#[test]
fn bc09_saved_cancel_on_each_side_of_start_keeps_actual_send_certainty() {
    for (point, expected_posts) in [
        (AdvicePoint::BeforeCredentialReload, 0),
        (AdvicePoint::AfterCredentialReloadBeforeGate, 0),
        (AdvicePoint::AfterGateStartedBeforeInnerSend, 1),
    ] {
        let f = SavedFixture::new();
        let wire = Wire::new(Reply::Pending);
        let mut claim = claim(&f, c0_fixture::Store::configured(), wire.clone());
        let control = claim.control();
        let cancel = control.clone();
        let reached = Arc::new(AtomicUsize::new(0));
        let seen = reached.clone();
        let runtime_dropped = Arc::new(AtomicUsize::new(0));
        let ended = runtime_dropped.clone();
        claim.observe(Arc::new(move |p| {
            if p == point {
                seen.fetch_add(1, Ordering::SeqCst);
                cancel.cancel();
            }
            if p == AdvicePoint::AfterRuntimeShutdownBeforeJoin {
                ended.fetch_add(1, Ordering::SeqCst);
            }
        }));
        let reply = std::thread::spawn(move || claim.dispatch_worker())
            .join()
            .unwrap();
        assert_eq!(reached.load(Ordering::SeqCst), 1);
        assert_eq!(runtime_dropped.load(Ordering::SeqCst), 1);
        assert_eq!(wire.count(), expected_posts);
        assert_eq!(reply.started, expected_posts == 1);
        assert_eq!(control.started(), expected_posts == 1);
        let error = reply.result.err().expect("cancel returns no result");
        assert_eq!(error.code(), ErrorCode::Cancelled);
        assert_eq!(
            error.disposition(),
            if expected_posts == 0 {
                SendDisposition::NotSent
            } else {
                SendDisposition::MayHaveBeenSent
            }
        );
        f.assert_original();
    }
}
#[test]
fn bc09_saved_timeout_after_start_is_unknown_and_does_not_retry() {
    let f = SavedFixture::new();
    let wire = Wire::new(Reply::Pending);
    let mut claim = claim(&f, c0_fixture::Store::configured(), wire.clone());
    let observations = Arc::new(Mutex::new(Vec::new()));
    let seen = observations.clone();
    claim.observe(Arc::new(move |point| seen.lock().unwrap().push(point)));
    claim.pause_time();
    let reply = std::thread::spawn(move || claim.dispatch_worker())
        .join()
        .unwrap();
    let error = reply
        .result
        .err()
        .expect("paused-time pending transport must time out");
    assert_eq!(error.code(), ErrorCode::Timeout);
    assert!(reply.started);
    assert_eq!(wire.count(), 1);
    let points = observations.lock().unwrap();
    let releases: Vec<_> = points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            AdvicePoint::CredentialComparisonReleased { vacant } => Some((i, *vacant)),
            _ => None,
        })
        .collect();
    assert_eq!(
        releases.len(),
        1,
        "comparison clone is consumed exactly once"
    );
    assert!(
        releases[0].1,
        "real comparison slot is empty after clone drop"
    );
    let before_gate = points
        .iter()
        .position(|p| *p == AdvicePoint::AfterCredentialReloadBeforeGate)
        .unwrap();
    let started = points
        .iter()
        .position(|p| *p == AdvicePoint::AfterGateStartedBeforeInnerSend)
        .unwrap();
    let shutdown = points
        .iter()
        .position(|p| *p == AdvicePoint::AfterRuntimeShutdownBeforeJoin)
        .unwrap();
    assert!(
        releases[0].0 < before_gate && before_gate < started && started < shutdown,
        "Pending transport lifetime begins only after comparison-only credentials are released"
    );
    assert_eq!(error.disposition(), SendDisposition::MayHaveBeenSent);
    f.assert_original();
}
#[test]
fn bc11_saved_success_uses_fixed_original_and_each_reevaluation_needs_new_claim() {
    let f = SavedFixture::new();
    let store = c0_fixture::Store::configured();
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let mut first = f.prepare(store.clone(), wire.clone());
    let first_id = first.preview().unwrap().id;
    let once = first
        .claim_advice(first_id, &f.saved, context())
        .ok()
        .unwrap();
    let reply = std::thread::spawn(move || once.dispatch_worker())
        .join()
        .unwrap();
    assert!(reply.started);
    assert_eq!(reply.result.unwrap(), c0_fixture::expected(false));
    wire.assert_request(0, c0_fixture::HOST, &f.original);
    assert!(first.claim_advice(first_id, &f.saved, context()).is_err());
    assert_eq!(wire.count(), 1);
    let mut second = f.prepare(store, wire.clone());
    let second_id = second.preview().unwrap().id;
    assert_ne!(second_id, first_id);
    let twice = second
        .claim_advice(second_id, &f.saved, context())
        .ok()
        .unwrap();
    assert!(std::thread::spawn(move || twice.dispatch_worker())
        .join()
        .unwrap()
        .result
        .is_ok());
    assert_eq!(wire.count(), 2);
    wire.assert_request(1, c0_fixture::HOST, &f.original);
    f.assert_original();
}

#[test]
fn bc11_sending_record_binds_saved_disclosures_and_independent_confirmation_hash() {
    let f = SavedFixture::new();
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let mut prepared = f.prepare(c0_fixture::Store::configured(), wire.clone());
    let preview = prepared.preview().unwrap().clone();
    assert_eq!(preview.audio_label, "ファイル取込");
    assert_eq!(preview.reference, c0_fixture::REFERENCE);
    assert_eq!(
        preview.recipient,
        "Alibaba Cloudで評価し、この試行に結果を保存する（教材・成績・Codexへは反映しない）"
    );
    assert!(!preview.recipient.contains("この評価画面のみ"));
    let claim = prepared
        .claim_advice(preview.id, &f.saved, context())
        .ok()
        .unwrap();
    let id = RunId::parse("55555555-5555-4555-8555-000000000091").unwrap();
    let at = RecordedAt {
        utc_millis: 1_700_000_000_000,
        offset_minutes: 540,
    };
    let run = claim.sending(id.clone(), at).unwrap();
    let destination = sha(c0_fixture::HOST.as_bytes()).as_str().to_owned();
    let record = serde_json::json!([
        "wordweave5/advice-confirmation/v1",
        f.saved.trial_id(),
        f.saved.trial().revision,
        f.saved.target().expected.sha256,
        f.saved.audio_hash(),
        f.saved.reference_hash(),
        "ファイル取込",
        "wav",
        f.original.len(),
        8_000,
        1,
        8,
        "Alibaba Cloud",
        preview.purpose,
        "Alibaba Cloudで評価し、この試行に結果を保存する（教材・成績・Codexへは反映しない）",
        destination,
        "qwen3.8-omni-flash",
        "medium",
        [preview.id.owner, preview.id.generation, preview.id.serial],
        1,
        1,
        id,
        [at.utc_millis, at.offset_minutes]
    ]);
    assert_eq!(run.confirmation, sha(&serde_json::to_vec(&record).unwrap()));
    assert_eq!(run.destination, destination);
    assert_eq!(run.state, AdviceRunState::Sending);
    assert_eq!(run.send, SendCertainty::NotSent);
    assert_eq!(run.confirmed_at, at);
    assert_eq!(run.started_at, at);
    assert!(run.result.is_none() && run.failure.is_none() && run.ended_at.is_none());
    assert_eq!(
        run.versions.provider,
        "qwen-audio/v1;model=qwen3.8-omni-flash;effort=medium"
    );
    assert_eq!(run.versions.prompt, "reading/v1");
    assert_eq!(run.versions.parser, "reading-sse/v1");
    let json = serde_json::to_string(&run).unwrap();
    assert!(!json.contains(c0_fixture::KEY));
    assert!(!json.contains(c0_fixture::HOST));
    assert_eq!(wire.count(), 0);
    f.assert_original();
}

#[test]
fn bc05_saved_foreign_trial_and_wrong_audio_cannot_claim_or_prepare() {
    let f = SavedFixture::new();
    let other = SavedFixture::new();
    let store = c0_fixture::Store::configured();
    let wire = Wire::new(Reply::Feedback(c0_fixture::ASSESSED));
    let mut prepared = f.prepare(store.clone(), wire.clone());
    let id = prepared.preview().unwrap().id;
    assert_ne!(f.saved.trial_id(), other.saved.trial_id());
    assert!(prepared.claim_advice(id, &other.saved, context()).is_err());
    let mut altered = f.original.clone();
    let last = altered.len() - 1;
    altered[last] ^= 1;
    assert!(PreparedAdvice::prepare(
        f.saved.clone(),
        AudioInput::parse(altered).unwrap(),
        context(),
        store,
        wire.clone()
    )
    .is_err());
    assert_eq!(wire.count(), 0);
    f.assert_original();
    other.assert_original();
}

#[test]
fn bc11_saved_three_assessments_and_transport_failures_keep_distinct_results() {
    const MISMATCH: &str = r#"{"assessment":"reference_mismatch","heard_text":"A different sentence.","summary":"Read the displayed reference again.","strengths":[],"improvements":[],"unassessable_reason":null}"#;
    for (feedback, assessment) in [
        (c0_fixture::ASSESSED, qwen_audio::Assessment::Assessed),
        (
            c0_fixture::UNASSESSABLE,
            qwen_audio::Assessment::Unassessable,
        ),
        (MISMATCH, qwen_audio::Assessment::ReferenceMismatch),
    ] {
        let f = SavedFixture::new();
        let wire = Wire::new(Reply::Feedback(feedback));
        let claim = claim(&f, c0_fixture::Store::configured(), wire.clone());
        let reply = std::thread::spawn(move || claim.dispatch_worker())
            .join()
            .unwrap();
        assert!(reply.started);
        assert_eq!(wire.count(), 1);
        let result = reply.result.unwrap();
        assert_eq!(result.feedback.assessment, assessment);
        assert!(
            result.actual_model.is_none()
                && result.actual_effort.is_none()
                && result.usage.is_none()
        );
        f.assert_original();
    }
    for (response, code) in [
        (Reply::Network, ErrorCode::Network),
        (Reply::Status(401), ErrorCode::Authentication),
    ] {
        let f = SavedFixture::new();
        let wire = Wire::new(response);
        let claim = claim(&f, c0_fixture::Store::configured(), wire.clone());
        let reply = std::thread::spawn(move || claim.dispatch_worker())
            .join()
            .unwrap();
        assert!(reply.started);
        assert_eq!(wire.count(), 1);
        let error = reply.result.err().unwrap();
        assert_eq!(error.code(), code);
        assert_eq!(error.disposition(), SendDisposition::MayHaveBeenSent);
        f.assert_original();
    }
}
