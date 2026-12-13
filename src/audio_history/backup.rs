//! Read-only backup history snapshots and pure union planning.
//! Neither a verified snapshot nor a union plan authorizes history publication.

use std::path::Path;

use super::{
    closure::{contract_error, error, verify_snapshot},
    HistoryError, HistoryErrorKind, HistoryLimits, HistoryReader, HistoryRoot, RootRef, TrialId,
    VerifiedClosure,
};

pub(crate) struct VerifiedHistorySnapshot {
    reference: Option<RootRef>,
    document: Option<HistoryRoot>,
    closure: VerifiedClosure,
}

impl VerifiedHistorySnapshot {
    pub(crate) fn reference(&self) -> Option<&RootRef> {
        self.reference.as_ref()
    }

    pub(crate) fn document(&self) -> Option<&HistoryRoot> {
        self.document.as_ref()
    }

    pub(crate) fn closure(&self) -> &VerifiedClosure {
        &self.closure
    }
}

pub(crate) fn verify_backup_history(
    source: &Path,
    root: Option<&RootRef>,
    limits: HistoryLimits,
) -> Result<VerifiedHistorySnapshot, HistoryError> {
    let reader = HistoryReader::for_root(source, limits)?;
    let Some(reference) = root else {
        return Ok(VerifiedHistorySnapshot {
            reference: None,
            document: None,
            closure: VerifiedClosure {
                objects: Vec::new(),
                total_bytes: 0,
            },
        });
    };
    let (document, closure) = verify_snapshot(&reader, reference)?;
    Ok(VerifiedHistorySnapshot {
        reference: Some(reference.clone()),
        document: Some(document),
        closure,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnionRoot {
    KeepCurrent,
    UseIncoming,
    Merged(HistoryRoot),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryUnionPlan {
    pub root: UnionRoot,
    pub added: Vec<TrialId>,
    pub duplicates: Vec<TrialId>,
}

/// Plans a structurally validated union without reading objects or changing inputs.
/// Object bytes and their reference closure must be verified by the caller.
pub fn plan_history_union(
    current: Option<&HistoryRoot>,
    incoming: Option<&HistoryRoot>,
) -> Result<HistoryUnionPlan, HistoryError> {
    // Validate each root independently before even an adoption or no-op. A valid
    // peer must not repair an invalid receipt relationship or sequence.
    if let Some(current) = current {
        current.validate().map_err(contract_error)?;
    }
    if let Some(incoming) = incoming {
        incoming.validate().map_err(contract_error)?;
    }

    let Some(incoming) = incoming else {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::KeepCurrent,
            added: Vec::new(),
            duplicates: Vec::new(),
        });
    };
    let mut ordered_incoming: Vec<_> = incoming.trials.iter().collect();
    ordered_incoming.sort_by_key(|(id, head)| (head.admitted_sequence, *id));
    let Some(current) = current else {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::UseIncoming,
            added: ordered_incoming
                .into_iter()
                .map(|(id, _)| id.clone())
                .collect(),
            duplicates: Vec::new(),
        });
    };

    let mut additions = Vec::new();
    let mut duplicates = Vec::new();
    for (id, head) in ordered_incoming {
        match current.trials.get(id) {
            Some(existing) if existing.document != head.document => {
                return Err(error(HistoryErrorKind::Conflict));
            }
            Some(_) => duplicates.push(id.clone()),
            None => additions.push((id, head)),
        }
    }
    duplicates.sort();

    let mut new_receipts = Vec::new();
    for (id, receipt) in &incoming.receipts {
        match current.receipts.get(id) {
            Some(existing) if existing != receipt => {
                return Err(error(HistoryErrorKind::Conflict));
            }
            Some(_) => {}
            None => new_receipts.push((id, receipt)),
        }
    }

    // A no-op preserves the current reference, even at the counter limits.
    if additions.is_empty() && new_receipts.is_empty() {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::KeepCurrent,
            added: Vec::new(),
            duplicates,
        });
    }

    let revision = current
        .revision
        .max(incoming.revision)
        .checked_add(1)
        .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
    let mut merged = current.clone();
    merged.schema_version = 1;
    merged.revision = revision;
    let mut added = Vec::with_capacity(additions.len());
    for (id, head) in additions {
        let sequence = merged.next_save_sequence;
        merged.next_save_sequence = sequence
            .checked_add(1)
            .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
        let mut head = head.clone();
        head.admitted_sequence = sequence;
        merged.trials.insert(id.clone(), head);
        added.push(id.clone());
    }
    for (id, receipt) in new_receipts {
        merged.receipts.insert(id.clone(), receipt.clone());
    }
    merged.validate().map_err(contract_error)?;

    Ok(HistoryUnionPlan {
        root: UnionRoot::Merged(merged),
        added,
        duplicates,
    })
}

// ACOUSTIC-HISTORY-001 I3-V2; design-i3-verify §4/6 and verify-notes §1.
// Independent fixtures, expected closure inventory, and file/directory ledger.
#[cfg(all(test, windows))]
mod i3_v2_snapshot_tests {
    use super::verify_backup_history;
    use crate::assets;
    use crate::audio_history::{closure, *};
    use acoustic_analysis::{
        AnalysisProfile, AnalysisReport, AnalysisStatus, Measures, MissingReason, PitchMeasure,
        SampleValue, TimedValue,
    };
    use serde::Serialize;
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    const MIB: usize = 1024 * 1024;
    const RAW: &[u8] = b"V2 synthetic original; never decoded or sent";
    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[derive(Debug, PartialEq, Eq)]
    enum Entry {
        Directory,
        File(Vec<u8>),
    }

    fn ledger(base: &Path) -> BTreeMap<PathBuf, Entry> {
        fn visit(base: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
            for child in fs::read_dir(path).unwrap() {
                let path = child.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                assert!(!metadata.file_type().is_symlink(), "fixture has no links");
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if metadata.is_dir() {
                    entries.insert(relative, Entry::Directory);
                    visit(base, &path, entries);
                } else {
                    assert!(metadata.is_file());
                    entries.insert(relative, Entry::File(fs::read(&path).unwrap()));
                }
            }
        }
        let mut entries = BTreeMap::new();
        visit(base, base, &mut entries);
        entries
    }

    struct Fixture {
        temp: PathBuf,
        source: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let temp = std::env::temp_dir().join(format!(
                "ww5-i3-v2-author-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&temp).expect("unique isolated fixture");
            let source = temp.join("source");
            fs::create_dir_all(source.join("audio-history/assets")).unwrap();
            fs::create_dir_all(source.join("audio-history/work/empty")).unwrap();
            fs::create_dir_all(source.join("audio-history/recovery")).unwrap();
            fs::write(
                source.join("audio-history/work/retained.tmp"),
                b"retain work",
            )
            .unwrap();
            fs::write(
                source.join("audio-history/recovery/pending.json"),
                b"not a recovery command",
            )
            .unwrap();
            fs::write(
                source.join("progress.json"),
                b"opaque source progress sentinel",
            )
            .unwrap();
            fs::write(
                source.join("custom.tsv"),
                b"opaque source teaching sentinel",
            )
            .unwrap();
            fs::create_dir_all(temp.join("existing-host/empty")).unwrap();
            fs::write(
                temp.join("existing-host/progress.json"),
                b"existing host progress",
            )
            .unwrap();
            fs::write(
                temp.join("existing-host/recording.bin"),
                b"preserve existing synthetic audio",
            )
            .unwrap();
            // No Storage::at/open and no held app.lock: the complete ledger can
            // read every fixture file on Windows without sharing violations.
            Self { temp, source }
        }

        fn path(&self, reference: &BlobRef) -> PathBuf {
            self.source
                .join("audio-history/assets")
                .join(format!("{}.bin", reference.sha256.as_str()))
        }

        fn put_bytes(&self, bytes: &[u8]) -> BlobRef {
            let reference = BlobRef {
                sha256: digest(bytes),
                bytes: bytes.len() as u64,
            };
            let path = self.path(&reference);
            if path.exists() {
                assert_eq!(fs::read(&path).unwrap(), bytes, "fixture collision");
            } else {
                fs::write(path, bytes).unwrap();
            }
            reference
        }

        fn put(&self, value: &impl Serialize) -> BlobRef {
            self.put_bytes(&serde_json::to_vec(value).unwrap())
        }

        fn padded(&self, value: &impl Serialize, size: usize) -> BlobRef {
            let mut bytes = serde_json::to_vec(value).unwrap();
            assert!(bytes.len() <= size);
            bytes.resize(size, b' ');
            self.put_bytes(&bytes)
        }

        fn root(&self, heads: &[(TrialId, BlobRef)]) -> (HistoryRoot, RootRef) {
            let document = HistoryRoot {
                schema_version: 1,
                revision: if heads.is_empty() { 0 } else { 7 },
                next_save_sequence: heads.len() as u64 + 1,
                trials: heads
                    .iter()
                    .enumerate()
                    .map(|(index, (id, document))| {
                        (
                            id.clone(),
                            TrialHead {
                                document: document.clone(),
                                admitted_sequence: index as u64 + 1,
                            },
                        )
                    })
                    .collect(),
                receipts: BTreeMap::new(),
            };
            document.validate().expect("handwritten root fixture");
            let reference = RootRef::new(self.put(&document));
            (document, reference)
        }

        fn one(&self, trial: &TrialRevision) -> (HistoryRoot, RootRef, BlobRef) {
            trial.validate().expect("handwritten trial fixture");
            let head = self.put(trial);
            let (document, reference) = self.root(&[(trial.id.clone(), head.clone())]);
            (document, reference, head)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Only this fixture's uniquely created directory is removed.
            let _ = fs::remove_dir_all(&self.temp);
        }
    }

    fn digest(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
    }

    fn trial_id(n: u64) -> TrialId {
        TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
    }

    fn run_id(n: u64) -> RunId {
        RunId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
    }

    fn at() -> RecordedAt {
        RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        }
    }

    fn trial(n: u64, original: BlobRef) -> TrialRevision {
        TrialRevision {
            schema_version: 1,
            id: trial_id(n),
            revision: 1,
            previous: None,
            created_at: at(),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original,
                    format: AudioFormat::Wav,
                    rate: 8_000,
                    channels: 1,
                    frames: 1,
                    origin: Origin::Imported,
                    warnings: vec![CaptureWarning::PartialRecording],
                },
                reference: ReferenceSnapshot {
                    text: "Read this sentence.".into(),
                    sha256: digest(b"Read this sentence."),
                    source: None,
                },
                goal: Some(GoalSnapshot {
                    text: "Keep this goal".into(),
                    version: digest(b"Keep this goal"),
                }),
                capture: CaptureProfile {
                    device: None,
                    distance: None,
                    gain: None,
                    environment: None,
                    confirmed_at: None,
                    version: digest(
                        br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                    ),
                },
            },
            claim: PracticeClaim::Reference,
            match_evidence: vec![],
            analysis: BTreeMap::new(),
            advice: BTreeMap::new(),
            reflections: vec![],
            trashed_at: None,
        }
    }

    fn report(rate: u32, dbfs: f64) -> AnalysisReport {
        // A handwritten one-frame report. No analyzer or audio decoder runs.
        let report = AnalysisReport {
            schema_version: 1,
            metrics_version: "acoustic-metrics-v1".into(),
            library_version: "0.1.0".into(),
            profile: AnalysisProfile::v1(),
            sample_rate: rate,
            channels: 1,
            input_frames: 1,
            pitch_engine: None,
            status: AnalysisStatus::Partial,
            measures: Measures {
                duration_seconds: 1.0 / f64::from(rate),
                rms_dbfs: SampleValue::Finite(dbfs),
                rms_frames: vec![TimedValue {
                    time_seconds: 0.5 / f64::from(rate),
                    value: SampleValue::Finite(dbfs),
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
        report.validate().expect("handwritten report fixture");
        report
    }

    fn analysis(
        trial: &TrialRevision,
        n: u64,
        state: AnalysisRunState,
        result: Option<BlobRef>,
    ) -> AnalysisRun {
        let failed = matches!(
            state,
            AnalysisRunState::Failed
                | AnalysisRunState::Cancelled
                | AnalysisRunState::TimedOut
                | AnalysisRunState::Interrupted
        );
        let run = AnalysisRun {
            schema_version: 1,
            id: run_id(n),
            trial: trial.id.clone(),
            audio: trial.input.audio.original.sha256.clone(),
            pcm: digest(b"synthetic PCM identity"),
            decoder: DecoderIdentity {
                name: "fixture".into(),
                version: "1".into(),
                binary_sha256: None,
            },
            profile: AnalysisProfile::v1(),
            state,
            started_at: at(),
            ended_at: (state != AnalysisRunState::Running).then(at),
            result,
            failure: failed.then(|| FailureCode {
                domain: FailureDomain::Analysis,
                code: "fixture_failure".into(),
            }),
        };
        run.validate().expect("handwritten analysis run fixture");
        run
    }

    fn feedback(summary: &str) -> AdviceResult {
        let result = AdviceResult {
            schema_version: 1,
            assessment: AdviceAssessment::Assessed,
            heard_text: Some("Read this sentence.".into()),
            summary: summary.into(),
            strengths: vec![],
            improvements: vec![AdviceImprovement {
                reference_excerpt: "this sentence".into(),
                observation: "fixture observation".into(),
                practice: "Repeat once".into(),
            }],
            unassessable_reason: None,
            requested_model: "fixture".into(),
            requested_effort: "fixture".into(),
            actual_model: None,
            actual_effort: None,
            usage: None,
        };
        result
            .validate()
            .expect("handwritten advice result fixture");
        result
    }

    fn advice(
        trial: &TrialRevision,
        n: u64,
        state: AdviceRunState,
        send: SendCertainty,
        result: Option<BlobRef>,
    ) -> AdviceRun {
        let run = AdviceRun {
            schema_version: 1,
            id: run_id(n),
            trial: trial.id.clone(),
            audio: trial.input.audio.original.sha256.clone(),
            reference: trial.input.reference.sha256.clone(),
            confirmed_at: at(),
            confirmation: digest(b"synthetic confirmation"),
            destination: "https://fixture.invalid".into(),
            versions: AdviceVersions {
                provider: "fixture".into(),
                prompt: "1".into(),
                parser: "1".into(),
            },
            state,
            send,
            started_at: at(),
            ended_at: (state != AdviceRunState::Sending).then(at),
            result,
            failure: matches!(state, AdviceRunState::Failed | AdviceRunState::Interrupted).then(
                || FailureCode {
                    domain: FailureDomain::Advice,
                    code: "fixture_failure".into(),
                },
            ),
        };
        run.validate().expect("handwritten advice run fixture");
        run
    }

    fn expected_closure(references: &[BlobRef]) -> VerifiedClosure {
        let mut unique = BTreeMap::new();
        for reference in references {
            if let Some(old) = unique.insert(reference.sha256.clone(), reference.clone()) {
                assert_eq!(old, *reference, "oracle has no inconsistent length");
            }
        }
        let objects: Vec<BlobRef> = unique.into_values().collect();
        let total_bytes = objects.iter().map(|object| object.bytes).sum();
        VerifiedClosure {
            objects,
            total_bytes,
        }
    }

    struct Bundle {
        document: HistoryRoot,
        reference: RootRef,
        expected: VerifiedClosure,
        old_trial: BlobRef,
        old_analysis_result: BlobRef,
        old_advice_result: BlobRef,
        latest: TrialRevision,
    }

    fn rich_bundle(f: &Fixture) -> Bundle {
        let original = f.put_bytes(RAW);
        let mut old = trial(1, original.clone());
        let old_report = f.put(&report(8_000, -6.0));
        let old_analysis = f.put(&analysis(
            &old,
            1,
            AnalysisRunState::Partial,
            Some(old_report.clone()),
        ));
        old.analysis.insert(run_id(1), old_analysis.clone());
        let old_feedback = f.put(&feedback("old saved feedback"));
        let old_advice = f.put(&advice(
            &old,
            2,
            AdviceRunState::Assessed,
            SendCertainty::ResponseReceived,
            Some(old_feedback.clone()),
        ));
        old.advice.insert(run_id(2), old_advice.clone());
        let sending = f.put(&advice(
            &old,
            3,
            AdviceRunState::Sending,
            SendCertainty::MayHaveBeenSent,
            None,
        ));
        old.advice.insert(run_id(3), sending.clone());
        let old_note = Reflection {
            schema_version: 1,
            trial: old.id.clone(),
            at: at(),
            text: "old saved note".into(),
        };
        old_note.validate().unwrap();
        let old_note = f.put(&old_note);
        old.reflections.push(old_note.clone());
        old.validate().unwrap();
        let old_document = f.put(&old);

        let mut latest = old.clone();
        latest.revision = 2;
        latest.previous = Some(old_document.clone());
        latest.trashed_at = Some(at());
        latest.analysis.clear();
        latest.advice.clear();
        latest.reflections.clear();
        let new_report = f.put(&report(8_000, -5.0));
        let new_analysis = f.put(&analysis(
            &latest,
            1,
            AnalysisRunState::Partial,
            Some(new_report.clone()),
        ));
        latest.analysis.insert(run_id(1), new_analysis.clone());
        let new_feedback = f.put(&feedback("new saved feedback"));
        let new_advice = f.put(&advice(
            &latest,
            2,
            AdviceRunState::Assessed,
            SendCertainty::ResponseReceived,
            Some(new_feedback.clone()),
        ));
        latest.advice.insert(run_id(2), new_advice.clone());
        let new_note = Reflection {
            schema_version: 1,
            trial: latest.id.clone(),
            at: at(),
            text: "new saved note".into(),
        };
        new_note.validate().unwrap();
        let new_note = f.put(&new_note);
        latest.reflections.push(new_note.clone());

        let mut retained_runs = Vec::new();
        for (n, state) in [
            (4, AnalysisRunState::Failed),
            (5, AnalysisRunState::Cancelled),
            (6, AnalysisRunState::TimedOut),
            (7, AnalysisRunState::Interrupted),
            (8, AnalysisRunState::Running),
        ] {
            let reference = f.put(&analysis(&latest, n, state, None));
            latest.analysis.insert(run_id(n), reference.clone());
            retained_runs.push(reference);
        }
        for (n, state, send) in [
            (9, AdviceRunState::Failed, SendCertainty::NotSent),
            (
                10,
                AdviceRunState::Interrupted,
                SendCertainty::MayHaveBeenSent,
            ),
        ] {
            let reference = f.put(&advice(&latest, n, state, send, None));
            latest.advice.insert(run_id(n), reference.clone());
            retained_runs.push(reference);
        }
        latest.validate().unwrap();
        let latest_document = f.put(&latest);
        let peer = trial(2, original.clone());
        peer.validate().unwrap();
        let peer_document = f.put(&peer);
        let (mut document, _) = f.root(&[
            (latest.id.clone(), latest_document.clone()),
            (peer.id.clone(), peer_document.clone()),
        ]);
        document.receipts.insert(
            OperationId::parse("22222222-2222-4222-8222-000000000001").unwrap(),
            OperationReceipt {
                request: digest(b"saved receipt"),
                committed_revision: 6,
                affected: vec![peer.id, latest.id.clone()],
            },
        );
        document.validate().unwrap();
        // Pretty JSON is deliberate: the returned reference must retain exact
        // input bytes, not become a compact reserialization of the document.
        let reference = RootRef::new(f.put_bytes(&serde_json::to_vec_pretty(&document).unwrap()));
        let mut references = vec![
            reference.as_blob().clone(),
            original,
            old_report.clone(),
            old_analysis,
            old_feedback.clone(),
            old_advice,
            sending,
            old_note,
            old_document.clone(),
            new_report,
            new_analysis,
            new_feedback,
            new_advice,
            new_note,
            latest_document,
            peer_document,
        ];
        references.extend(retained_runs);
        let expected = expected_closure(&references);
        Bundle {
            document,
            reference,
            expected,
            old_trial: old_document,
            old_analysis_result: old_report,
            old_advice_result: old_feedback,
            latest,
        }
    }

    fn check_success(
        f: &Fixture,
        reference: &RootRef,
        document: &HistoryRoot,
        expected: &VerifiedClosure,
        limits: HistoryLimits,
    ) {
        let before = ledger(&f.temp);
        let original_reference = reference.clone();
        let result = verify_backup_history(&f.source, Some(reference), limits);
        assert_eq!(
            ledger(&f.temp),
            before,
            "success path must leave all source/host bytes and directories unchanged"
        );
        let snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(error) => panic!("valid snapshot rejected: {error:?}"),
        };
        assert_eq!(snapshot.reference(), Some(reference));
        assert_eq!(snapshot.document(), Some(document));
        assert_eq!(snapshot.closure(), expected);
        assert_eq!(*reference, original_reference);
        assert!(
            !f.source.join("app.lock").exists(),
            "verification does not open Storage"
        );
    }

    fn check_error(
        f: &Fixture,
        reference: &RootRef,
        kind: HistoryErrorKind,
        limits: HistoryLimits,
    ) {
        let before = ledger(&f.temp);
        let original_reference = reference.clone();
        let result = verify_backup_history(&f.source, Some(reference), limits);
        assert_eq!(
            ledger(&f.temp),
            before,
            "rejection must leave all source/host bytes and directories unchanged"
        );
        match result {
            Err(error) => assert_eq!(error.kind, kind),
            Ok(_) => panic!("invalid snapshot accepted"),
        }
        assert_eq!(*reference, original_reference);
        assert!(!f.source.join("app.lock").exists());
    }

    #[test]
    fn v2_handwritten_fixture_has_valid_dtos_and_exact_expected_objects() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        assert_eq!(bundle.document.validate(), Ok(()));
        assert_eq!(bundle.latest.validate(), Ok(()));
        assert_eq!(bundle.expected.objects.len(), 23);
        assert!(bundle.latest.trashed_at.is_some());
        assert!(bundle.expected.objects.contains(&bundle.old_trial));
        assert!(bundle
            .expected
            .objects
            .contains(&bundle.old_analysis_result));
        assert!(bundle.expected.objects.contains(&bundle.old_advice_result));
        for object in &bundle.expected.objects {
            let bytes = fs::read(f.path(object)).unwrap();
            assert_eq!(bytes.len() as u64, object.bytes);
            assert_eq!(digest(&bytes), object.sha256);
        }
        assert_eq!(
            bundle.expected.total_bytes,
            bundle.expected.objects.iter().map(|r| r.bytes).sum::<u64>()
        );
    }

    #[test]
    fn v2_none_allows_nonexistent_source_without_creating_anything() {
        let f = Fixture::new();
        let missing = f.temp.join("does-not-exist");
        let before = ledger(&f.temp);
        let snapshot = verify_backup_history(&missing, None, HistoryLimits::v1())
            .ok()
            .expect("None is empty");
        assert!(snapshot.reference().is_none());
        assert!(snapshot.document().is_none());
        assert_eq!(
            snapshot.closure(),
            &VerifiedClosure {
                objects: vec![],
                total_bytes: 0
            }
        );
        assert_eq!(ledger(&f.temp), before);
        assert!(!missing.exists());
    }

    #[test]
    fn v2_none_does_not_scan_existing_objects_or_recovery_work() {
        let f = Fixture::new();
        fs::write(
            f.source.join("audio-history/assets/not-a-hash.bin"),
            b"invalid unrelated object",
        )
        .unwrap();
        let before = ledger(&f.temp);
        let snapshot = verify_backup_history(
            &f.source,
            None,
            HistoryLimits {
                max_nodes: 1,
                max_total_bytes: 1,
            },
        )
        .ok()
        .expect("None is empty");
        assert!(snapshot.reference().is_none());
        assert!(snapshot.document().is_none());
        assert_eq!(
            snapshot.closure(),
            &VerifiedClosure {
                objects: vec![],
                total_bytes: 0
            }
        );
        assert_eq!(ledger(&f.temp), before);
    }

    #[test]
    fn v2_invalid_limits_are_rejected_for_none_and_some_without_io() {
        let f = Fixture::new();
        let missing = RootRef::new(BlobRef {
            sha256: digest(b"missing root"),
            bytes: 1,
        });
        for limits in [
            HistoryLimits {
                max_nodes: 0,
                max_total_bytes: 1,
            },
            HistoryLimits {
                max_nodes: 100_001,
                max_total_bytes: 1,
            },
            HistoryLimits {
                max_nodes: 1,
                max_total_bytes: 0,
            },
        ] {
            let before = ledger(&f.temp);
            let result = verify_backup_history(&f.temp.join("missing"), None, limits);
            match result {
                Err(error) => assert_eq!(error.kind, HistoryErrorKind::InvalidDocument),
                Ok(_) => panic!("None bypassed limit validation"),
            }
            assert_eq!(ledger(&f.temp), before);
            check_error(&f, &missing, HistoryErrorKind::InvalidDocument, limits);
        }
    }

    #[test]
    fn v2_empty_present_root_is_retained_and_counts_as_one_object() {
        let f = Fixture::new();
        let (document, reference) = f.root(&[]);
        let expected = expected_closure(&[reference.as_blob().clone()]);
        check_success(
            &f,
            &reference,
            &document,
            &expected,
            HistoryLimits {
                max_nodes: 1,
                max_total_bytes: expected.total_bytes,
            },
        );
    }

    #[test]
    fn v2_snapshot_retains_all_versions_trash_shared_audio_failed_unknown_and_cancelled_states() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        assert_ne!(
            bundle.reference.as_blob().sha256,
            digest(&serde_json::to_vec(&bundle.document).unwrap())
        );
        let unreferenced = f.put_bytes(b"unreferenced retained object");
        assert!(!bundle.expected.objects.contains(&unreferenced));
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_snapshot_tuple_and_existing_verify_match_the_independent_closure() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let reader = HistoryReader::for_root(&f.source, HistoryLimits::v1()).unwrap();
        let before = ledger(&f.temp);
        let (document, closure) =
            closure::verify_snapshot(&reader, &bundle.reference).expect("full snapshot");
        assert_eq!(document, bundle.document);
        assert_eq!(closure, bundle.expected);
        assert_eq!(
            reader.verify_closure(&bundle.reference).unwrap(),
            bundle.expected
        );
        assert_eq!(ledger(&f.temp), before);
    }

    #[test]
    fn v2_missing_previous_revision_is_not_partial_success() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_trial)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_analysis_result_in_previous_revision_rejects_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_analysis_result)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_advice_result_in_previous_revision_rejects_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_advice_result)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_original_is_not_a_readable_partial_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.latest.input.audio.original)).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_missing_root_is_rejected_without_creating_source() {
        let f = Fixture::new();
        let reference = RootRef::new(BlobRef {
            sha256: digest(b"missing"),
            bytes: 100,
        });
        check_error(
            &f,
            &reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_same_length_hash_damage_is_rejected() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let path = f.path(&bundle.old_advice_result);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        assert_eq!(bytes.len() as u64, bundle.old_advice_result.bytes);
        fs::write(path, bytes).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::DamagedObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_wrong_physical_length_is_rejected() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let path = f.path(&bundle.old_analysis_result);
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b' ');
        fs::write(path, bytes).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::DamagedObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_root_map_id_must_match_trial_document() {
        let f = Fixture::new();
        let t = trial(1, f.put_bytes(RAW));
        t.validate().unwrap();
        let (_, reference) = f.root(&[(trial_id(2), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_previous_revision_requires_exact_predecessor_and_unchanged_input() {
        for change in [0, 1, 2] {
            let f = Fixture::new();
            let old = trial(1, f.put_bytes(RAW));
            let mut next = old.clone();
            next.revision = 2;
            next.previous = Some(f.put(&old));
            match change {
                0 => next.revision = 3,
                1 => next.id = trial_id(2),
                _ => next.input.audio.frames = 2,
            }
            next.validate().unwrap();
            let (_, reference, _) = f.one(&next);
            check_error(
                &f,
                &reference,
                HistoryErrorKind::RelationshipMismatch,
                HistoryLimits::v1(),
            );
        }
    }

    #[test]
    fn v2_analysis_run_relationship_is_checked() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let mut run = analysis(&t, 1, AnalysisRunState::Running, None);
        run.trial = trial_id(2);
        run.validate().unwrap();
        t.analysis.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_individually_valid_report_must_match_trial_sample_rate() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let run = analysis(
            &t,
            1,
            AnalysisRunState::Partial,
            Some(f.put(&report(16_000, -6.0))),
        );
        t.analysis.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_advice_run_relationship_is_checked() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let mut run = advice(
            &t,
            1,
            AdviceRunState::Sending,
            SendCertainty::MayHaveBeenSent,
            None,
        );
        run.reference = digest(b"different reference");
        run.validate().unwrap();
        t.advice.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_reflection_relationship_is_checked() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let note = Reflection {
            schema_version: 1,
            trial: trial_id(2),
            at: at(),
            text: "different trial".into(),
        };
        note.validate().unwrap();
        t.reflections.push(f.put(&note));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_shared_hash_with_conflicting_lengths_is_rejected() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let first = trial(1, original.clone());
        let mut second = trial(2, original);
        second.input.audio.original.bytes += 1;
        first.validate().unwrap();
        second.validate().unwrap();
        let (_, reference) = f.root(&[
            (first.id.clone(), f.put(&first)),
            (second.id.clone(), f.put(&second)),
        ]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::RelationshipMismatch,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_unknown_root_and_trial_versions_are_rejected() {
        let f = Fixture::new();
        let (mut document, _) = f.root(&[]);
        document.schema_version = 2;
        assert_eq!(
            document.validate().unwrap_err().code,
            ContractErrorCode::UnknownVersion
        );
        let reference = RootRef::new(f.put(&document));
        check_error(
            &f,
            &reference,
            HistoryErrorKind::UnsupportedVersion,
            HistoryLimits::v1(),
        );
        let mut t = trial(1, f.put_bytes(RAW));
        t.schema_version = 2;
        let (_, reference) = f.root(&[(t.id.clone(), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::UnsupportedVersion,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_hash_valid_unknown_root_field_and_malformed_json_are_rejected() {
        let f = Fixture::new();
        let (document, _) = f.root(&[]);
        let mut wire = serde_json::to_value(&document).unwrap();
        wire["unknown"] = serde_json::json!(true);
        let reference = RootRef::new(f.put(&wire));
        check_error(
            &f,
            &reference,
            HistoryErrorKind::InvalidDocument,
            HistoryLimits::v1(),
        );
        let malformed = RootRef::new(f.put_bytes(b"{not valid JSON}"));
        check_error(
            &f,
            &malformed,
            HistoryErrorKind::InvalidDocument,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_exact_node_and_distinct_byte_limits_accept_shared_original_once() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let original = &bundle.latest.input.audio.original;
        assert_eq!(
            bundle
                .expected
                .objects
                .iter()
                .filter(|object| *object == original)
                .count(),
            1
        );
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits {
                max_nodes: bundle.expected.objects.len(),
                max_total_bytes: bundle.expected.total_bytes,
            },
        );
    }

    #[test]
    fn v2_one_less_node_budget_rejects_full_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits {
                max_nodes: bundle.expected.objects.len() - 1,
                max_total_bytes: bundle.expected.total_bytes,
            },
        );
    }

    #[test]
    fn v2_one_less_total_byte_budget_rejects_full_snapshot() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits {
                max_nodes: bundle.expected.objects.len(),
                max_total_bytes: bundle.expected.total_bytes - 1,
            },
        );
    }

    #[test]
    fn v2_read_budget_above_two_gib_is_not_treated_as_application_quota() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits {
                max_nodes: 100_000,
                max_total_bytes: u64::MAX,
            },
        );
    }

    fn missing_blob(label: &[u8], bytes: u64) -> BlobRef {
        BlobRef {
            sha256: digest(label),
            bytes,
        }
    }

    #[test]
    fn v2_root_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let reference = RootRef::new(missing_blob(
            b"oversized missing root",
            (8 * MIB + 1) as u64,
        ));
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_trial_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let (_, reference) = f.root(&[(
            trial_id(1),
            missing_blob(b"oversized missing trial", 256 * 1024 + 1),
        )]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_original_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let t = trial(
            1,
            missing_blob(b"oversized missing original", (6 * MIB + 1) as u64),
        );
        assert_eq!(
            t.validate().unwrap_err().code,
            ContractErrorCode::LimitExceeded
        );
        let (_, reference) = f.root(&[(t.id.clone(), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_report_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        let run = analysis(
            &t,
            1,
            AnalysisRunState::Partial,
            Some(missing_blob(
                b"oversized missing report",
                (2 * MIB + 1) as u64,
            )),
        );
        t.analysis.insert(run.id.clone(), f.put(&run));
        let (_, reference, _) = f.one(&t);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_generic_document_cap_is_checked_before_missing_object_io() {
        let f = Fixture::new();
        let mut t = trial(1, f.put_bytes(RAW));
        t.analysis.insert(
            run_id(1),
            missing_blob(b"oversized missing run", (12 * MIB + 1) as u64),
        );
        assert_eq!(
            t.validate().unwrap_err().code,
            ContractErrorCode::LimitExceeded
        );
        let (_, reference) = f.root(&[(t.id.clone(), f.put(&t))]);
        check_error(
            &f,
            &reference,
            HistoryErrorKind::LimitExceeded,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_exact_root_cap_is_accepted_and_retains_padded_reference() {
        let f = Fixture::new();
        let (document, _) = f.root(&[]);
        let reference = RootRef::new(f.padded(&document, 8 * MIB));
        let expected = expected_closure(&[reference.as_blob().clone()]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_trial_cap_is_accepted() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let t = trial(1, original.clone());
        t.validate().unwrap();
        let head = f.padded(&t, 256 * 1024);
        let (document, reference) = f.root(&[(t.id, head.clone())]);
        let expected = expected_closure(&[reference.as_blob().clone(), head, original]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_original_cap_is_accepted_without_audio_decode() {
        let f = Fixture::new();
        let original = f.put_bytes(&vec![b'x'; 6 * MIB]);
        let t = trial(1, original.clone());
        let (document, reference, head) = f.one(&t);
        let expected = expected_closure(&[reference.as_blob().clone(), head, original]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_report_cap_is_accepted() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let mut t = trial(1, original.clone());
        let report = f.padded(&report(8_000, -6.0), 2 * MIB);
        let run = analysis(&t, 1, AnalysisRunState::Partial, Some(report.clone()));
        let run_ref = f.put(&run);
        t.analysis.insert(run.id, run_ref.clone());
        let (document, reference, head) = f.one(&t);
        let expected =
            expected_closure(&[reference.as_blob().clone(), head, original, report, run_ref]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_exact_generic_document_cap_is_accepted() {
        let f = Fixture::new();
        let original = f.put_bytes(RAW);
        let mut t = trial(1, original.clone());
        let run = analysis(&t, 1, AnalysisRunState::Running, None);
        let run_ref = f.padded(&run, 12 * MIB);
        t.analysis.insert(run.id, run_ref.clone());
        let (document, reference, head) = f.one(&t);
        let expected = expected_closure(&[reference.as_blob().clone(), head, original, run_ref]);
        check_success(&f, &reference, &document, &expected, HistoryLimits::v1());
    }

    #[test]
    fn v2_existing_verify_and_snapshot_return_same_failure_classification() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        fs::remove_file(f.path(&bundle.old_analysis_result)).unwrap();
        let reader = HistoryReader::for_root(&f.source, HistoryLimits::v1()).unwrap();
        let before = ledger(&f.temp);
        assert_eq!(
            closure::verify_snapshot(&reader, &bundle.reference)
                .unwrap_err()
                .kind,
            HistoryErrorKind::MissingObject
        );
        assert_eq!(
            reader.verify_closure(&bundle.reference).unwrap_err().kind,
            HistoryErrorKind::MissingObject
        );
        assert_eq!(ledger(&f.temp), before);
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
    }

    #[test]
    fn v2_rejected_missing_object_can_be_retried_after_external_restoration() {
        let f = Fixture::new();
        let bundle = rich_bundle(&f);
        let path = f.path(&bundle.old_analysis_result);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        check_error(
            &f,
            &bundle.reference,
            HistoryErrorKind::MissingObject,
            HistoryLimits::v1(),
        );
        fs::write(path, original).unwrap();
        check_success(
            &f,
            &bundle.reference,
            &bundle.document,
            &bundle.expected,
            HistoryLimits::v1(),
        );
    }
}
