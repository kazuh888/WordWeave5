//! Independent ordinary recovery approval regressions through the real UI.
//! Child of app::history_job_ui_tests; uses public persistence APIs for fixtures.
//! Fixture pattern reused from W wj02_original_only_recovery_requires_explicit_same_operation:
//! real HistoryWriter/AfterObject(0), retained original, strict recover_page readback.
//! No hand-written intent JSON, private fields, real user data, HTTP or credentials.
use super::*;
use std::sync::atomic::AtomicBool;
use wordweave5::audio_history::jobs::HistoryWorker;
use wordweave5::audio_history::*;
use wordweave5::store::{HistoryCommitOutcome, ProgressHistoryHead};

#[derive(Clone, Copy, Debug)]
enum Stage {
    Association,
    Published,
}
struct StopAfterOriginal;
impl HistoryFaults for StopAfterOriginal {
    fn check(&self, checkpoint: HistoryCheckpoint) -> Result<(), HistoryError> {
        if checkpoint == (HistoryCheckpoint::AfterObject { index: 0 }) {
            Err(HistoryError {
                kind: HistoryErrorKind::Io,
            })
        } else {
            Ok(())
        }
    }
}
fn operation(n: u64) -> OperationId {
    OperationId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn trial_id(n: u64) -> TrialId {
    TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn fixture() -> Fixture {
    let mut f = Fixture::new(true, false);
    f.choose(&wav());
    f.activate("history-save");
    f.settle();
    u::close_reading(&mut f.app).unwrap();
    f
}
fn request(f: &Fixture, n: u64) -> FrozenHistoryRequest {
    let store = f.app.storage.as_ref().unwrap();
    let progress = store.read_progress().unwrap();
    let view = HistoryReader::new(store).read_snapshot(progress.audio_history.as_ref());
    assert!(view.diagnostics.is_empty());
    let template = &view.trials[0].document;
    let mut input = template.input.clone();
    let mut original = wav();
    original[44..46].copy_from_slice(&(n as i16).to_le_bytes());
    input.audio.original = BlobRef {
        sha256: Sha256::parse(&wordweave5::assets::sha256(&original).unwrap()).unwrap(),
        bytes: original.len() as u64,
    };
    input.reference.text = format!("Synthetic recovery request {n}.");
    input.reference.sha256 = hash_reference(&input.reference.text).unwrap();
    FrozenHistoryRequest::new(
        HistoryMutation::CreateTrial {
            id: trial_id(n),
            created_at: template.created_at,
            input,
            claim: PracticeClaim::Reference,
            duplicate: None,
        },
        vec![Arc::from(original)],
    )
    .unwrap()
}
fn seed(f: &mut Fixture, op: &OperationId, req: &FrozenHistoryRequest, stage: Stage) {
    let store = f.app.storage.as_mut().unwrap();
    let base = store.read_progress().unwrap().audio_history;
    let faults: &dyn HistoryFaults = match stage {
        Stage::Association => &StopAfterOriginal,
        Stage::Published => &NoHistoryFaults,
    };
    let mut writer =
        HistoryWriter::with_faults(store, &ProgressHistoryHead, HistoryQuota::v1(), faults)
            .unwrap();
    let prepared = match writer.prepare(op.clone(), base.as_ref(), req).unwrap() {
        PrepareOutcome::Ready(p) => p,
        _ => panic!("FIXTURE: candidate unexpectedly committed or duplicate"),
    };
    match stage {
        Stage::Association => assert!(
            writer.publish(&prepared).is_err(),
            "FIXTURE: original fault missed"
        ),
        Stage::Published => assert!(matches!(
            writer.publish(&prepared).unwrap(),
            PublishOutcome::Published(_)
        )),
    }
    drop(writer);
    let candidate = candidate(f, op);
    assert_eq!(&candidate.request, req.request_hash());
    assert_eq!(
        candidate.state,
        match stage {
            Stage::Association => RecoveryState::AssociationReady,
            Stage::Published => RecoveryState::PublishedUncommitted,
        }
    );
    match stage {
        Stage::Association => {
            let original = match req.mutation() {
                HistoryMutation::CreateTrial { input, .. } => &input.audio.original,
                _ => panic!("FIXTURE: original-only CreateTrial expected"),
            };
            assert!(
                !candidate.missing.is_empty(),
                "FIXTURE: AssociationReady requires unpublished derived objects"
            );
            assert!(
                !candidate.missing.contains(original),
                "FIXTURE: AssociationReady must retain the original payload"
            );
            let retained = HistoryReader::new(f.app.storage.as_ref().unwrap())
                .read_original(original)
                .expect("FIXTURE: retained original must pass real hash/length validation");
            assert_eq!(retained.len() as u64, original.bytes);
        }
        Stage::Published => assert!(
            candidate.missing.is_empty(),
            "FIXTURE: replacement must be valid and self-contained"
        ),
    }
}
fn candidate(f: &Fixture, op: &OperationId) -> RecoveryCandidate {
    let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
    let page = worker.recover_page(None).unwrap();
    assert!(
        page.diagnostics.is_empty(),
        "FIXTURE: damaged candidate is not the reported bug"
    );
    page.candidates
        .into_iter()
        .find(|c| &c.operation == op)
        .expect("FIXTURE: candidate missing")
}
fn show(f: &mut Fixture) {
    f.activate("history-show");
    f.activate("history-recovery");
    f.settle();
    assert_eq!(
        u::controls(&f.ctx)
            .iter()
            .filter(|c| c.key == "history-recover")
            .count(),
        1
    );
}
fn keep_counts(f: &Fixture, before: &super::super::history_jobs_tests::Probe) {
    let after = h::probe(&f.app);
    assert_eq!(after.analyses, before.analyses);
    assert_eq!(after.decodes, before.decodes);
    f.no_post();
}
fn replace(f: &mut Fixture, op: &OperationId, req: &FrozenHistoryRequest, stage: Stage) {
    // Only the explicit synthetic intent is removed to model a valid same-ID replacement.
    // Existing objects (including the original A) remain byte-for-byte intact.
    let root = f.root.join("data/audio-history");
    let intent = root.join("recovery").join(format!("{}.json", op.as_str()));
    assert!(intent.starts_with(&f.root) && f.root.starts_with(std::env::temp_dir()));
    fs::remove_file(intent).unwrap();
    seed(f, op, req, stage);
}
fn reject_old_then_reconfirm(stage: Stage) {
    let mut f = fixture();
    let op = operation(201);
    let old = request(&f, 101);
    let replacement = request(&f, 102);
    seed(&mut f, &op, &old, stage);
    show(&mut f);
    let displayed = candidate(&f, &op);
    replace(&mut f, &op, &replacement, stage);
    let changed = candidate(&f, &op);
    assert_eq!(changed.operation, displayed.operation);
    assert_ne!(changed.request, displayed.request);
    let before = inventory(&f.root.join("data/audio-history"));
    let trials = f.trials();
    let counts = h::probe(&f.app);
    // No refresh: press the control whose displayed approval belonged to A.
    f.activate("history-recover");
    f.settle();
    assert_eq!(
        inventory(&f.root.join("data/audio-history")),
        before,
        "stale approval performed a write"
    );
    assert_eq!(
        f.trials(),
        trials,
        "replacement B was adopted under approval of A"
    );
    assert_eq!(candidate(&f, &op), changed);
    keep_counts(&f, &counts);
    // Explicitly refresh/reconfirm, then the exact newly displayed B may be recovered.
    f.activate("history-recovery");
    f.settle();
    f.activate("history-recover");
    f.settle();
    let after = f.trials();
    assert_eq!(after.len(), trials.len() + 1);
    let adopted = after
        .iter()
        .find(|t| t.id == trial_id(102).as_str())
        .unwrap();
    assert_eq!(adopted.reference, "Synthetic recovery request 102.");
    assert_eq!(&adopted.original[44..46], &102_i16.to_le_bytes());
    assert!(after.iter().all(|t| t.id != trial_id(101).as_str()));
    assert!(after.iter().any(|t| t == &trials[0]));
    keep_counts(&f, &counts);
}

#[test]
fn ra01_association_ready_replacement_cannot_use_displayed_old_approval() {
    reject_old_then_reconfirm(Stage::Association);
}
#[test]
fn ra02_published_uncommitted_replacement_cannot_use_displayed_old_approval() {
    reject_old_then_reconfirm(Stage::Published);
}

fn publish_existing(
    f: &mut Fixture,
    op: &OperationId,
    req: &FrozenHistoryRequest,
) -> PublishedHistory {
    let mut writer = HistoryWriter::new(
        f.app.storage.as_mut().unwrap(),
        &ProgressHistoryHead,
        HistoryQuota::v1(),
    )
    .unwrap();
    let prepared = match writer.resume(op, req).unwrap() {
        PrepareOutcome::Ready(p) => p,
        _ => panic!("FIXTURE: pending candidate expected"),
    };
    match writer.publish(&prepared).unwrap() {
        PublishOutcome::Published(p) => p,
        _ => panic!("FIXTURE: publish must not commit"),
    }
}
#[test]
fn ra03_state_changed_without_request_change_requires_fresh_confirmation() {
    let mut f = fixture();
    let op = operation(202);
    let req = request(&f, 103);
    seed(&mut f, &op, &req, Stage::Association);
    show(&mut f);
    let before_candidate = candidate(&f, &op);
    let _ = publish_existing(&mut f, &op, &req);
    let after_candidate = candidate(&f, &op);
    assert_eq!(before_candidate.request, after_candidate.request);
    assert_ne!(before_candidate.state, after_candidate.state);
    let before = inventory(&f.root.join("data/audio-history"));
    let trials = f.trials();
    f.activate("history-recover");
    f.settle();
    assert_eq!(inventory(&f.root.join("data/audio-history")), before);
    assert_eq!(f.trials(), trials);
    f.no_post();
    f.activate("history-recovery");
    f.settle();
    f.activate("history-recover");
    f.settle();
    assert!(f.trials().iter().any(|t| t.id == trial_id(103).as_str()));
}

#[test]
fn ra04_already_committed_candidate_only_confirms_and_does_not_finish_intent() {
    let mut f = fixture();
    let op = operation(203);
    let req = request(&f, 104);
    seed(&mut f, &op, &req, Stage::Published);
    let published = publish_existing(&mut f, &op, &req);
    let result = f
        .app
        .storage
        .as_ref()
        .unwrap()
        .commit_history(&published, Some(&AtomicBool::new(false)))
        .unwrap();
    assert!(matches!(result, HistoryCommitOutcome::Committed(_)));
    assert_eq!(candidate(&f, &op).state, RecoveryState::AlreadyCommitted);
    show(&mut f);
    let before = inventory(&f.root.join("data/audio-history"));
    let trials = f.trials();
    let counts = h::probe(&f.app);
    f.activate("history-recover");
    f.settle();
    assert_eq!(f.trials(), trials);
    assert_eq!(
        inventory(&f.root.join("data/audio-history")),
        before,
        "confirmation must not finish/delete intent"
    );
    keep_counts(&f, &counts);
}

#[test]
fn ra05_same_request_state_and_missing_on_new_root_require_fresh_confirmation() {
    let mut f = fixture();
    let op = operation(204);
    let req = request(&f, 105);
    let unrelated_op = operation(205);
    let unrelated = request(&f, 106);
    seed(&mut f, &op, &req, Stage::Published);
    show(&mut f);
    let displayed = candidate(&f, &op);
    let old_root = f
        .app
        .storage
        .as_ref()
        .unwrap()
        .read_progress()
        .unwrap()
        .audio_history;
    // Real unrelated commit changes the root. Finish only its own intent.
    seed(&mut f, &unrelated_op, &unrelated, Stage::Published);
    let published = publish_existing(&mut f, &unrelated_op, &unrelated);
    let committed = match f
        .app
        .storage
        .as_ref()
        .unwrap()
        .commit_history(&published, None)
        .unwrap()
    {
        HistoryCommitOutcome::Committed(c) => c,
        _ => panic!("FIXTURE: unrelated commit cancelled"),
    };
    HistoryWriter::new(
        f.app.storage.as_mut().unwrap(),
        &ProgressHistoryHead,
        HistoryQuota::v1(),
    )
    .unwrap()
    .finish(&committed)
    .unwrap();
    replace(&mut f, &op, &req, Stage::Published);
    assert_eq!(
        candidate(&f, &op),
        displayed,
        "FIXTURE: only root/plan must change"
    );
    assert_ne!(
        f.app
            .storage
            .as_ref()
            .unwrap()
            .read_progress()
            .unwrap()
            .audio_history,
        old_root
    );
    let before = inventory(&f.root.join("data/audio-history"));
    let trials = f.trials();
    let counts = h::probe(&f.app);
    f.activate("history-recover");
    f.settle();
    assert_eq!(inventory(&f.root.join("data/audio-history")), before);
    assert_eq!(f.trials(), trials);
    keep_counts(&f, &counts);
    f.activate("history-recovery");
    f.settle();
    f.activate("history-recover");
    f.settle();
    assert!(f.trials().iter().any(|t| t.id == trial_id(105).as_str()));
    assert!(f.trials().iter().any(|t| t.id == trial_id(106).as_str()));
    keep_counts(&f, &counts);
}

#[test]
fn ra06_missing_original_after_display_is_preserved_and_can_be_reconfirmed_after_repair() {
    let mut f = fixture();
    let op = operation(206);
    let req = request(&f, 107);
    seed(&mut f, &op, &req, Stage::Association);
    show(&mut f);
    let displayed = candidate(&f, &op);
    let original = match req.mutation() {
        HistoryMutation::CreateTrial { input, .. } => input.audio.original.clone(),
        _ => unreachable!(),
    };
    let path = f
        .root
        .join("data/audio-history/assets")
        .join(format!("{}.bin", original.sha256.as_str()));
    let original_bytes = fs::read(&path).unwrap();
    assert_eq!(original_bytes.len() as u64, original.bytes);
    fs::remove_file(&path).unwrap(); // isolated candidate's object only, not an existing trial
    let changed = candidate(&f, &op);
    assert_eq!(changed.request, displayed.request);
    assert_eq!(changed.state, RecoveryState::OriginalMissing);
    assert!(changed.missing.contains(&original));
    let before = inventory(&f.root.join("data/audio-history"));
    let trials = f.trials();
    let counts = h::probe(&f.app);
    f.activate("history-recover");
    f.settle();
    assert_eq!(inventory(&f.root.join("data/audio-history")), before);
    assert_eq!(f.trials(), trials);
    keep_counts(&f, &counts);
    fs::write(path, original_bytes).unwrap();
    assert_eq!(candidate(&f, &op), displayed);
    f.activate("history-recovery");
    f.settle();
    f.activate("history-recover");
    f.settle();
    assert!(f.trials().iter().any(|t| t.id == trial_id(107).as_str()));
    keep_counts(&f, &counts);
}

#[test]
fn ra07_unchanged_valid_candidate_recovers_exact_displayed_request_once() {
    for stage in [Stage::Association, Stage::Published] {
        let mut f = fixture();
        let op = operation(207);
        let req = request(&f, 108);
        seed(&mut f, &op, &req, stage);
        show(&mut f);
        let saved = f.trials();
        let counts = h::probe(&f.app);
        f.activate("history-recover");
        f.settle();
        let after = f.trials();
        assert_eq!(after.len(), saved.len() + 1);
        let adopted = after
            .iter()
            .find(|t| t.id == trial_id(108).as_str())
            .unwrap();
        assert_eq!(adopted.reference, "Synthetic recovery request 108.");
        assert_eq!(&adopted.original[44..46], &108_i16.to_le_bytes());
        assert!(after.iter().any(|t| t == &saved[0]));
        keep_counts(&f, &counts);
        // Merely showing the page again grants no second write or new trial.
        let bytes = inventory(&f.root.join("data/audio-history"));
        f.activate("history-recovery");
        f.settle();
        assert_eq!(f.trials(), after);
        assert_eq!(inventory(&f.root.join("data/audio-history")), bytes);
        keep_counts(&f, &counts);
    }
}
