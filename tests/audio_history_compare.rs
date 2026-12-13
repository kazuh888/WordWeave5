//! I7-host independent acceptance: handwritten immutable files, one fixed root,
//! partial reads and shared comparison. No user data, analyzer or network.
#![cfg(windows)]

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use acoustic_analysis::{
    AnalysisProfile, AnalysisReport, AnalysisStatus, EngineIdentity, Measures, MissingReason,
    PitchMeasure, Quality, QualityKind, SampleValue, TimedValue,
};
use practice_history::compare::{
    compare, prepare_trial, AnalysisRead, CompareRequest, DuplicateScope, EvidenceInput,
    ExclusionReason, MatchState, PreparedTrial, SelectedAnalysis, TrialInput,
};
use serde::Serialize;
use wordweave5::{
    assets::{self, AssetKind, AssetStore},
    audio_history::{load_comparison, ComparisonLoad, *},
    store::{Progress, Storage},
};

const MIB: usize = 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);

struct TempRoot(PathBuf);
impl TempRoot {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ww5-compare-author-{}-{nonce}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("create unique synthetic root");
        Self(path)
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        // This value owns only the uniquely created disposable directory.
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Fixture {
    storage: Storage,
    temp: TempRoot,
}
struct Case {
    trial: TrialRevision,
    run: AnalysisRun,
    report: AnalysisReport,
    run_ref: BlobRef,
    report_ref: BlobRef,
}
struct RootFixture {
    reference: RootRef,
    document: HistoryRoot,
}
struct AdviceFixture {
    run: AdviceRun,
    result: AdviceResult,
    run_ref: BlobRef,
    result_ref: BlobRef,
}

fn digest(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&assets::sha256(bytes).unwrap()).unwrap()
}
fn tid(n: u64) -> TrialId {
    TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn rid(n: u64) -> RunId {
    RunId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
}
fn at(n: i64) -> RecordedAt {
    RecordedAt {
        utc_millis: 1_700_000_000_000 + n,
        offset_minutes: 540,
    }
}

// The track and aggregate values are derived by hand. Production comparison
// and analysis never generate the expected values or filesystem fixtures.
fn report(hz: f64) -> AnalysisReport {
    AnalysisReport {
        schema_version: 1,
        metrics_version: "acoustic-metrics-v1".into(),
        library_version: "0.1.0".into(),
        profile: AnalysisProfile::v1(),
        sample_rate: 8_000,
        channels: 1,
        input_frames: 800,
        pitch_engine: Some(EngineIdentity {
            name: "synthetic-pitch".into(),
            version: "1".into(),
            binary_sha256: Some(digest(b"synthetic pitch executable").as_str().into()),
            script_sha256: Some(digest(b"synthetic pitch script").as_str().into()),
        }),
        status: AnalysisStatus::Complete,
        measures: Measures {
            duration_seconds: 0.1,
            rms_dbfs: SampleValue::Finite(-6.0),
            rms_frames: (0_u32..10)
                .map(|k| {
                    let start = k * 80;
                    let end = (start + 200).min(800);
                    TimedValue {
                        time_seconds: f64::from(start + end) / 16_000.0,
                        value: SampleValue::Finite(-6.0),
                    }
                })
                .collect(),
            low_intervals: vec![],
            low_total_seconds: 0.0,
            low_fraction: 0.0,
            pitch: PitchMeasure {
                frames: [0.03, 0.04, 0.05]
                    .map(|time_seconds| TimedValue {
                        time_seconds,
                        value: SampleValue::Finite(hz),
                    })
                    .into(),
                median_hz: SampleValue::Finite(hz),
                p10_hz: SampleValue::Finite(hz),
                p90_hz: SampleValue::Finite(hz),
                valid_frame_fraction: SampleValue::Finite(1.0),
            },
        },
        quality: vec![],
    }
}

impl Fixture {
    fn new() -> Self {
        let temp = TempRoot::new();
        let storage = Storage::at(temp.0.join("host")).unwrap();
        Self { storage, temp }
    }
    fn put_bytes(&self, bytes: &[u8]) -> BlobRef {
        let asset = AssetStore::new(self.storage.dir.join("audio-history"))
            .put(AssetKind::FileBlob, bytes)
            .unwrap();
        assert_eq!(asset.id, digest(bytes).as_str());
        BlobRef {
            sha256: Sha256::parse(&asset.id).unwrap(),
            bytes: asset.bytes,
        }
    }
    fn put(&self, value: &impl Serialize) -> BlobRef {
        self.put_bytes(&serde_json::to_vec(value).unwrap())
    }
    fn padded(&self, value: &impl Serialize, bytes: usize) -> BlobRef {
        let mut encoded = serde_json::to_vec(value).unwrap();
        assert!(encoded.len() < bytes);
        encoded.resize(bytes, b' ');
        self.put_bytes(&encoded)
    }
    fn path(&self, reference: &BlobRef) -> PathBuf {
        let path = self
            .storage
            .dir
            .join("audio-history/assets")
            .join(format!("{}.bin", reference.sha256.as_str()));
        assert!(path.starts_with(&self.temp.0));
        path
    }
    fn remove(&self, reference: &BlobRef) {
        fs::remove_file(self.path(reference)).unwrap();
    }
    fn damage(&self, reference: &BlobRef) {
        fs::write(self.path(reference), vec![b'x'; reference.bytes as usize]).unwrap();
    }
    fn case(&self, n: u64) -> Case {
        let original = self.put_bytes(format!("synthetic original audio {n}").as_bytes());
        let text = "Synthetic sentence.";
        let reference = digest(text.as_bytes());
        // Literal field order independently fixes the capture hash contract.
        let capture_hash = digest(br#"{"device":"synthetic microphone","distance":"20 cm","gain":"fixed gain","environment":"synthetic room"}"#);
        let mut trial = TrialRevision {
            schema_version: 1,
            id: tid(n),
            revision: 1,
            previous: None,
            created_at: at(n as i64),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original: original.clone(),
                    format: AudioFormat::Wav,
                    rate: 8_000,
                    channels: 1,
                    frames: 800,
                    origin: Origin::Imported,
                    warnings: vec![],
                },
                reference: ReferenceSnapshot {
                    text: text.into(),
                    sha256: reference.clone(),
                    source: Some(SourceTag {
                        host: "synthetic-host".into(),
                        id: "synthetic-material".into(),
                        version: "1".into(),
                    }),
                },
                goal: None,
                capture: CaptureProfile {
                    device: Some("synthetic microphone".into()),
                    distance: Some("20 cm".into()),
                    gain: Some("fixed gain".into()),
                    environment: Some("synthetic room".into()),
                    confirmed_at: Some(at(0)),
                    version: capture_hash,
                },
            },
            claim: PracticeClaim::Practice {
                performed_at: at(n as i64),
                self_speaker_confirmed_at: at(0),
                time_confirmed_at: at(0),
                duplicate_confirmed: false,
            },
            match_evidence: vec![MatchEvidence::HumanConfirmed {
                at: at(0),
                audio: original.sha256.clone(),
                reference,
            }],
            analysis: BTreeMap::new(),
            advice: BTreeMap::new(),
            reflections: vec![],
            trashed_at: None,
        };
        let report = report(100.0);
        report.validate().expect("valid hand-derived report");
        let report_ref = self.put(&report);
        let run = AnalysisRun {
            schema_version: 1,
            id: rid(1),
            trial: trial.id.clone(),
            audio: original.sha256,
            pcm: digest(format!("synthetic PCM {n}").as_bytes()),
            decoder: DecoderIdentity {
                name: "synthetic-decoder".into(),
                version: "1".into(),
                binary_sha256: Some(digest(b"synthetic decoder executable")),
            },
            profile: AnalysisProfile::v1(),
            state: AnalysisRunState::Complete,
            started_at: at(0),
            ended_at: Some(at(1)),
            result: Some(report_ref.clone()),
            failure: None,
        };
        run.validate().unwrap();
        let run_ref = self.put(&run);
        trial.analysis.insert(run.id.clone(), run_ref.clone());
        trial.validate().unwrap();
        Case {
            trial,
            run,
            report,
            run_ref,
            report_ref,
        }
    }
    fn root(&self, trials: &[&TrialRevision]) -> RootFixture {
        let heads: Vec<_> = trials
            .iter()
            .map(|t| {
                t.validate()
                    .expect("valid synthetic trial before saving head");
                (t.id.clone(), self.put(t))
            })
            .collect();
        self.root_heads(&heads)
    }
    fn root_heads(&self, heads: &[(TrialId, BlobRef)]) -> RootFixture {
        let document = HistoryRoot {
            schema_version: 1,
            revision: u64::from(!heads.is_empty()),
            next_save_sequence: heads.len() as u64 + 1,
            trials: heads
                .iter()
                .enumerate()
                .map(|(i, (id, document))| {
                    (
                        id.clone(),
                        TrialHead {
                            document: document.clone(),
                            admitted_sequence: i as u64 + 1,
                        },
                    )
                })
                .collect(),
            receipts: BTreeMap::new(),
        };
        document.validate().expect("valid synthetic root");
        RootFixture {
            reference: RootRef::new(self.put(&document)),
            document,
        }
    }
    fn advice(&self, case: &mut Case, n: u64, assessment: AdviceAssessment) -> AdviceFixture {
        let (state, evidence) = match assessment {
            AdviceAssessment::Assessed => (
                AdviceRunState::Assessed,
                MatchEvidence::AiAssessed { run: rid(n) },
            ),
            AdviceAssessment::ReferenceMismatch => (
                AdviceRunState::ReferenceMismatch,
                MatchEvidence::AiMismatch { run: rid(n) },
            ),
            AdviceAssessment::Unassessable => (
                AdviceRunState::Unassessable,
                MatchEvidence::AiUnassessable { run: rid(n) },
            ),
        };
        let result = AdviceResult {
            schema_version: 1,
            assessment,
            heard_text: (assessment != AdviceAssessment::Unassessable)
                .then(|| "Synthetic sentence.".into()),
            summary: "Synthetic feedback.".into(),
            strengths: vec![],
            improvements: vec![],
            unassessable_reason: (assessment == AdviceAssessment::Unassessable)
                .then(|| "Synthetic missing speech.".into()),
            requested_model: "synthetic-model".into(),
            requested_effort: "synthetic-effort".into(),
            actual_model: None,
            actual_effort: None,
            usage: None,
        };
        result.validate().unwrap();
        let result_ref = self.put(&result);
        let run = AdviceRun {
            schema_version: 1,
            id: rid(n),
            trial: case.trial.id.clone(),
            audio: case.trial.input.audio.original.sha256.clone(),
            reference: case.trial.input.reference.sha256.clone(),
            confirmed_at: at(0),
            confirmation: digest(b"synthetic confirmation"),
            destination: "https://synthetic.invalid".into(),
            versions: AdviceVersions {
                provider: "synthetic".into(),
                prompt: "1".into(),
                parser: "1".into(),
            },
            state,
            send: SendCertainty::ResponseReceived,
            started_at: at(0),
            ended_at: Some(at(1)),
            result: Some(result_ref.clone()),
            failure: None,
        };
        run.validate().unwrap();
        let run_ref = self.put(&run);
        case.trial.advice.insert(run.id.clone(), run_ref.clone());
        case.trial.match_evidence.push(evidence);
        AdviceFixture {
            run,
            result,
            run_ref,
            result_ref,
        }
    }
}
impl Case {
    fn refresh(&mut self, f: &Fixture) {
        self.report.validate().unwrap();
        self.report_ref = f.put(&self.report);
        self.replace_result(f, self.report_ref.clone());
    }
    fn replace_result(&mut self, f: &Fixture, result: BlobRef) {
        self.run.result = Some(result);
        self.run.validate().unwrap();
        self.run_ref = f.put(&self.run);
        self.trial
            .analysis
            .insert(self.run.id.clone(), self.run_ref.clone());
    }
    fn duplicate_of(&mut self, f: &Fixture, other: &Case, confirmed: bool) {
        self.trial.input.audio.original = other.trial.input.audio.original.clone();
        self.run.audio = other.run.audio.clone();
        self.trial.match_evidence = vec![MatchEvidence::HumanConfirmed {
            at: at(0),
            audio: self.run.audio.clone(),
            reference: self.trial.input.reference.sha256.clone(),
        }];
        if let PracticeClaim::Practice {
            duplicate_confirmed,
            ..
        } = &mut self.trial.claim
        {
            *duplicate_confirmed = confirmed;
        }
        self.refresh(f);
    }
}

fn selected(cases: &[&Case]) -> BTreeMap<TrialId, RunId> {
    cases
        .iter()
        .map(|c| (c.trial.id.clone(), c.run.id.clone()))
        .collect()
}
fn summary(load: &ComparisonLoad, n: u64) -> &PreparedTrial {
    load.trials
        .iter()
        .find(|p| p.summary().id == tid(n))
        .expect("expected retained trial")
}
fn ids(load: &ComparisonLoad) -> Vec<TrialId> {
    load.trials.iter().map(|p| p.summary().id.clone()).collect()
}
fn diagnostic(load: &ComparisonLoad, n: u64, kind: HistoryErrorKind) -> bool {
    load.diagnostics
        .iter()
        .any(|d| d.trial.as_ref() == Some(&tid(n)) && d.error.kind == kind)
}
fn expect_error(value: Result<ComparisonLoad, HistoryError>, kind: HistoryErrorKind) {
    match value {
        Err(error) => assert_eq!(error.kind, kind),
        Ok(_) => panic!("invalid request must fail: {kind:?}"),
    }
}
fn comparison_request<'a>(base: &'a PreparedTrial, scope: DuplicateScope) -> CompareRequest<'a> {
    CompareRequest {
        cohort: base.cohort(),
        current: None,
        duplicate_scope: scope,
    }
}
fn unique(refs: impl IntoIterator<Item = BlobRef>) -> (usize, u64) {
    let map: BTreeMap<_, _> = refs
        .into_iter()
        .map(|r| (r.sha256.clone(), r.bytes))
        .collect();
    (map.len(), map.values().sum())
}
fn case_refs(root: &RootFixture, case: &Case) -> Vec<BlobRef> {
    vec![
        root.document.trials[&case.trial.id].document.clone(),
        case.trial.input.audio.original.clone(),
        case.run_ref.clone(),
        case.report_ref.clone(),
    ]
}
#[derive(Debug, PartialEq, Eq)]
enum TreeEntry {
    Directory,
    File(Vec<u8>),
}
fn tree(path: &Path) -> BTreeMap<PathBuf, TreeEntry> {
    fn visit(base: &Path, path: &Path, out: &mut BTreeMap<PathBuf, TreeEntry>) {
        for item in fs::read_dir(path).unwrap() {
            let path = item.unwrap().path();
            let relative = path.strip_prefix(base).unwrap().to_owned();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if relative == Path::new("host").join("app.lock") {
                // Every caller snapshots TempRoot, whose Storage is at host/.
                // The held Windows byte-range lock forbids fs::read. A regular
                // zero-length file has exactly one possible byte sequence.
                assert!(
                    metadata.file_type().is_file(),
                    "fixture lock must be a regular file"
                );
                assert_eq!(metadata.len(), 0, "fixture lock must remain empty");
                out.insert(relative, TreeEntry::File(vec![]));
            } else if metadata.is_dir() {
                out.insert(relative, TreeEntry::Directory);
                visit(base, &path, out);
            } else {
                assert!(
                    metadata.file_type().is_file(),
                    "fixture ledger contains only regular files/directories"
                );
                out.insert(relative, TreeEntry::File(fs::read(path).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(path, path, &mut out);
    out
}

#[test]
fn host01_no_root_is_empty_complete_and_read_only_but_rejects_selected_trial() {
    let f = Fixture::new();
    let before = tree(&f.temp.0);
    let reader = HistoryReader::new(&f.storage);
    let load = load_comparison(&reader, None, &BTreeMap::new()).unwrap();
    assert_eq!(load.root, None);
    assert!(load.trials.is_empty());
    assert!(load.diagnostics.is_empty());
    assert!(load.original_available.is_empty());
    assert_eq!(load.unavailable_trial_count, 0);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    expect_error(
        load_comparison(&reader, None, &BTreeMap::from([(tid(1), rid(1))])),
        HistoryErrorKind::RelationshipMismatch,
    );
    assert!(!f.storage.dir.join("audio-history").exists());
    assert_eq!(tree(&f.temp.0), before);
}

#[test]
fn host02_real_saved_files_project_exactly_into_shared_comparison() {
    let f = Fixture::new();
    let a = f.case(1);
    let mut b = f.case(2);
    b.report = report(150.0);
    b.report.quality = vec![Quality {
        kind: QualityKind::ClipCandidate,
        fraction: Some(0.25),
    }];
    b.trial.input.audio.warnings = vec![CaptureWarning::PartialRecording];
    b.refresh(&f);
    // Root save sequence opposes TrialId; practiced UTC remains authoritative.
    let root = f.root(&[&b.trial, &a.trial]);
    let before = tree(&f.temp.0);
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&root.reference),
        &selected(&[&a, &b]),
    )
    .unwrap();
    assert_eq!(load.root, Some(root.reference.clone()));
    assert_eq!(ids(&load), [tid(1), tid(2)]);
    assert_eq!(load.unavailable_trial_count, 0);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert!(load.diagnostics.is_empty());
    assert_eq!(
        load.original_available,
        BTreeMap::from([(tid(1), true), (tid(2), true)])
    );
    for (case, sequence, hz) in [(&a, 2, 100.0), (&b, 1, 150.0)] {
        let direct = prepare_trial(
            TrialInput {
                trial: &case.trial,
                admitted_sequence: sequence,
                analysis: Some(SelectedAnalysis {
                    id: &case.run.id,
                    read: AnalysisRead::Available {
                        run: &case.run,
                        report: Some(&case.report),
                    },
                }),
            },
            std::iter::empty::<EvidenceInput>(),
        )
        .unwrap();
        let actual = summary(&load, if hz == 100.0 { 1 } else { 2 });
        assert_eq!(actual, &direct);
        let s = actual.summary();
        assert_eq!(
            s.values.as_ref().unwrap().f0_median_hz,
            SampleValue::Finite(hz)
        );
        assert_eq!(
            s.values.as_ref().unwrap().rms_dbfs,
            SampleValue::Finite(-6.0)
        );
        assert_eq!(s.values.as_ref().unwrap().duration_seconds, 0.1);
        assert_eq!(s.selected_run, Some(rid(1)));
        assert_eq!(s.evidence, case.trial.match_evidence);
        assert_eq!(s.quality, case.report.quality);
        assert_eq!(s.capture_warnings, case.trial.input.audio.warnings);
    }
    let compared = compare(
        &load.trials,
        CompareRequest {
            current: Some(&tid(2)),
            ..comparison_request(summary(&load, 1), load.duplicate_scope)
        },
    )
    .unwrap();
    assert_eq!(compared.points, [tid(1), tid(2)]);
    assert_eq!(compared.selection.first, Some(tid(1)));
    assert_eq!(compared.selection.previous, Some(tid(1)));
    assert_eq!(compared.selection.current, Some(tid(2)));
    assert_eq!(tree(&f.temp.0), before);
}

#[test]
fn host03_all_35_heads_are_loaded_while_existing_reader_page_stays_32() {
    let f = Fixture::new();
    let cases: Vec<_> = (1..=35).map(|n| f.case(n)).collect();
    let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
    let selections = selected(&cases.iter().collect::<Vec<_>>());
    let before = tree(&f.temp.0);
    let reader = HistoryReader::new(&f.storage);
    let page = reader.read_snapshot(Some(&root.reference));
    assert_eq!(page.trials.len(), 32);
    assert_eq!(page.next_after, Some(tid(32)));
    let load = load_comparison(&reader, Some(&root.reference), &selections).unwrap();
    let expected: Vec<_> = (1..=35).map(tid).collect();
    assert_eq!(ids(&load), expected);
    assert_eq!(load.unavailable_trial_count, 0);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert!(load.diagnostics.is_empty());
    assert_eq!(
        compare(
            &load.trials,
            comparison_request(summary(&load, 1), load.duplicate_scope)
        )
        .unwrap()
        .points,
        expected
    );
    assert_eq!(tree(&f.temp.0), before);
}

#[test]
fn host04_unselected_35th_head_still_participates_in_duplicate_inventory() {
    let f = Fixture::new();
    let mut cases: Vec<_> = (1..=35).map(|n| f.case(n)).collect();
    let (first, rest) = cases.split_at_mut(1);
    rest[33].duplicate_of(&f, &first[0], false);
    let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&root.reference),
        &selected(&[&cases[0]]),
    )
    .unwrap();
    assert_eq!(load.trials.len(), 35);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert_eq!(summary(&load, 35).summary().selected_run, None);
    let c = compare(
        &load.trials,
        comparison_request(summary(&load, 1), load.duplicate_scope),
    )
    .unwrap();
    assert!(c.points.is_empty());
    assert!(c.rows[&tid(1)]
        .reasons
        .contains(&ExclusionReason::AmbiguousDuplicate));
    assert!(c.rows[&tid(35)]
        .reasons
        .contains(&ExclusionReason::AmbiguousDuplicate));
    assert_eq!(c.rows[&tid(1)].duplicates.records_with_same_bytes, 2);
    assert_eq!(c.rows[&tid(1)].duplicates.unconfirmed_practice_records, 2);
}

#[test]
fn host05_root_failures_keep_the_original_error_instead_of_empty_success() {
    for (case, kind) in [
        ("missing", HistoryErrorKind::MissingObject),
        ("damaged", HistoryErrorKind::DamagedObject),
        ("invalid", HistoryErrorKind::InvalidDocument),
        ("version", HistoryErrorKind::UnsupportedVersion),
        ("cap", HistoryErrorKind::LimitExceeded),
    ] {
        let f = Fixture::new();
        let c = f.case(1);
        let mut root = f.root(&[&c.trial]);
        match case {
            "missing" => f.remove(root.reference.as_blob()),
            "damaged" => f.damage(root.reference.as_blob()),
            "invalid" => root.reference = RootRef::new(f.put_bytes(b"synthetic invalid JSON")),
            "version" => {
                root.document.schema_version = 2;
                root.reference = RootRef::new(f.put(&root.document));
            }
            "cap" => root.reference = RootRef::new(f.padded(&root.document, 8 * MIB + 1)),
            _ => unreachable!(),
        }
        let before = tree(&f.temp.0);
        expect_error(
            load_comparison(
                &HistoryReader::new(&f.storage),
                Some(&root.reference),
                &BTreeMap::new(),
            ),
            kind,
        );
        assert_eq!(tree(&f.temp.0), before, "{case}");
    }
}

#[test]
fn host06_selected_trial_and_run_must_belong_to_the_explicit_root() {
    let f = Fixture::new();
    let c = f.case(1);
    let root = f.root(&[&c.trial]);
    for selections in [
        BTreeMap::from([(tid(99), rid(1))]),
        BTreeMap::from([(tid(1), rid(99))]),
    ] {
        expect_error(
            load_comparison(
                &HistoryReader::new(&f.storage),
                Some(&root.reference),
                &selections,
            ),
            HistoryErrorKind::RelationshipMismatch,
        );
    }
}

#[test]
fn host07_unread_first_or_later_head_keeps_neighbors_but_makes_inventory_incomplete() {
    for broken in [1, 2] {
        let f = Fixture::new();
        let cases: Vec<_> = (1..=3).map(|n| f.case(n)).collect();
        let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
        f.remove(&root.document.trials[&tid(broken)].document);
        let before = tree(&f.temp.0);
        let load = load_comparison(
            &HistoryReader::new(&f.storage),
            Some(&root.reference),
            &selected(&cases.iter().collect::<Vec<_>>()),
        )
        .unwrap();
        assert_eq!(
            ids(&load),
            (1..=3)
                .filter(|n| *n != broken)
                .map(tid)
                .collect::<Vec<_>>()
        );
        assert_eq!(load.unavailable_trial_count, 1);
        assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete);
        assert!(diagnostic(&load, broken, HistoryErrorKind::MissingObject));
        assert!(summary(&load, 3).summary().values.is_some());
        let c = compare(
            &load.trials,
            comparison_request(summary(&load, 3), load.duplicate_scope),
        )
        .unwrap();
        assert!(c.points.is_empty());
        assert_eq!(
            c.reason_counts[&ExclusionReason::DuplicateScopeIncomplete],
            2
        );
        assert_eq!(tree(&f.temp.0), before);
    }
}

#[test]
fn host08_invalid_current_trial_is_not_prepared_and_later_head_is_read() {
    for (case, kind) in [
        ("json", HistoryErrorKind::InvalidDocument),
        ("hash", HistoryErrorKind::RelationshipMismatch),
        ("dto cap", HistoryErrorKind::LimitExceeded),
    ] {
        let f = Fixture::new();
        let a = f.case(1);
        let b = f.case(2);
        let bad = match case {
            "json" => f.put_bytes(b"invalid synthetic trial"),
            "hash" => {
                let mut t = a.trial.clone();
                t.input.reference.text.push('!');
                t.validate().unwrap();
                f.put(&t)
            }
            "dto cap" => {
                // Raw bytes fit the 256KiB read cap. The reference text exceeds
                // its own DTO field limit and returns the same LimitExceeded.
                let mut t = a.trial.clone();
                t.input.reference.text = "x".repeat(20_001);
                t.input.reference.sha256 = digest(t.input.reference.text.as_bytes());
                if let MatchEvidence::HumanConfirmed { reference, .. } = &mut t.match_evidence[0] {
                    *reference = t.input.reference.sha256.clone();
                }
                assert_eq!(
                    t.validate().unwrap_err().code,
                    ContractErrorCode::LimitExceeded
                );
                let r = f.put(&t);
                assert!(r.bytes < (256 * 1024));
                r
            }
            _ => unreachable!(),
        };
        let root = f.root_heads(&[(tid(1), bad), (tid(2), f.put(&b.trial))]);
        let load = load_comparison(
            &HistoryReader::new(&f.storage),
            Some(&root.reference),
            &selected(&[&a, &b]),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(2)], "{case}");
        assert!(diagnostic(&load, 1, kind), "{case}");
        assert_eq!(load.unavailable_trial_count, 1);
        assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete);
    }
}

#[test]
fn host09_previous_chain_is_validated_before_admitting_the_latest_trial() {
    for missing in [false, true] {
        let f = Fixture::new();
        let mut a = f.case(1);
        let b = f.case(2);
        let previous = f.put(&a.trial);
        a.trial.revision = 2;
        a.trial.previous = Some(previous.clone());
        if !missing {
            a.trial.created_at = at(99);
        }
        let root = f.root(&[&a.trial, &b.trial]);
        if missing {
            f.remove(&previous);
        }
        let load = load_comparison(
            &HistoryReader::new(&f.storage),
            Some(&root.reference),
            &selected(&[&a, &b]),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(2)]);
        assert_eq!(load.unavailable_trial_count, 1);
        assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete);
        assert!(diagnostic(
            &load,
            1,
            if missing {
                HistoryErrorKind::MissingObject
            } else {
                HistoryErrorKind::RelationshipMismatch
            }
        ));
    }
}

#[test]
fn host10_missing_or_damaged_original_preserves_saved_analysis_and_complete_inventory() {
    for damaged in [false, true] {
        let f = Fixture::new();
        let a = f.case(1);
        let b = f.case(2);
        let root = f.root(&[&a.trial, &b.trial]);
        if damaged {
            f.damage(&a.trial.input.audio.original);
        } else {
            f.remove(&a.trial.input.audio.original);
        }
        let before = tree(&f.temp.0);
        let load = load_comparison(
            &HistoryReader::new(&f.storage),
            Some(&root.reference),
            &selected(&[&a, &b]),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(1), tid(2)]);
        assert_eq!(
            load.original_available,
            BTreeMap::from([(tid(1), false), (tid(2), true)])
        );
        assert_eq!(load.unavailable_trial_count, 0);
        assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
        assert!(diagnostic(
            &load,
            1,
            if damaged {
                HistoryErrorKind::DamagedObject
            } else {
                HistoryErrorKind::MissingObject
            }
        ));
        assert_eq!(
            summary(&load, 1)
                .summary()
                .values
                .as_ref()
                .unwrap()
                .f0_median_hz,
            SampleValue::Finite(100.0)
        );
        assert_eq!(
            compare(
                &load.trials,
                comparison_request(summary(&load, 1), load.duplicate_scope)
            )
            .unwrap()
            .points,
            [tid(1), tid(2)]
        );
        assert_eq!(tree(&f.temp.0), before);
    }
}

#[test]
fn host11_unread_analysis_is_local_unavailable_without_losing_later_trials() {
    for (case, kind) in [
        ("run missing", HistoryErrorKind::MissingObject),
        ("report missing", HistoryErrorKind::MissingObject),
        ("report damaged", HistoryErrorKind::DamagedObject),
        ("report json", HistoryErrorKind::InvalidDocument),
        ("run relationship", HistoryErrorKind::RelationshipMismatch),
    ] {
        let f = Fixture::new();
        let mut a = f.case(1);
        let mut b = f.case(2);
        // Reports must differ so damage of T1's shared blob cannot break T2.
        b.report = report(150.0);
        b.refresh(&f);
        match case {
            "run missing" => f.remove(&a.run_ref),
            "report missing" => f.remove(&a.report_ref),
            "report damaged" => f.damage(&a.report_ref),
            "report json" => a.replace_result(&f, f.put_bytes(b"synthetic invalid report")),
            "run relationship" => {
                a.run.trial = tid(99);
                a.run.validate().unwrap();
                a.trial.analysis.insert(a.run.id.clone(), f.put(&a.run));
            }
            _ => unreachable!(),
        }
        let root = f.root(&[&a.trial, &b.trial]);
        let before = tree(&f.temp.0);
        let load = load_comparison(
            &HistoryReader::new(&f.storage),
            Some(&root.reference),
            &selected(&[&a, &b]),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(1), tid(2)], "{case}");
        assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
        assert_eq!(load.unavailable_trial_count, 0);
        assert!(diagnostic(&load, 1, kind), "{case}");
        let a = summary(&load, 1);
        assert_eq!(a.summary().selected_run, Some(rid(1)));
        assert_eq!(a.summary().run_state, None);
        assert_eq!(a.summary().values, None);
        assert!(a.reasons().contains(&ExclusionReason::AnalysisUnavailable));
        assert_eq!(
            summary(&load, 2)
                .summary()
                .values
                .as_ref()
                .unwrap()
                .f0_median_hz,
            SampleValue::Finite(150.0)
        );
        assert_eq!(tree(&f.temp.0), before);
    }
}

#[test]
fn host12_missing_ai_run_or_result_keeps_evidence_source_and_forbids_positive_promotion() {
    for missing_result in [false, true] {
        let f = Fixture::new();
        let mut a = f.case(1);
        let b = f.case(2);
        let advice = f.advice(&mut a, 10, AdviceAssessment::Assessed);
        let root = f.root(&[&a.trial, &b.trial]);
        f.remove(if missing_result {
            &advice.result_ref
        } else {
            &advice.run_ref
        });
        let load = load_comparison(
            &HistoryReader::new(&f.storage),
            Some(&root.reference),
            &selected(&[&a, &b]),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(1), tid(2)]);
        assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
        assert_eq!(load.unavailable_trial_count, 0);
        assert!(diagnostic(&load, 1, HistoryErrorKind::MissingObject));
        let a = summary(&load, 1);
        assert_eq!(a.summary().match_state, MatchState::Human);
        assert_eq!(a.summary().unavailable_evidence, [rid(10)]);
        assert_eq!(a.summary().evidence.len(), 2);
        assert!(a.reasons().contains(&ExclusionReason::EvidenceUnavailable));
        assert!(a.summary().values.is_some());
        assert_eq!(
            compare(
                &load.trials,
                comparison_request(summary(&load, 2), load.duplicate_scope)
            )
            .unwrap()
            .points,
            [tid(2)]
        );
    }
}

#[test]
fn host13_repeated_ai_reference_is_deduplicated_for_reading_but_preserved_in_summary() {
    let f = Fixture::new();
    let mut a = f.case(1);
    a.trial.match_evidence.clear();
    let _advice = f.advice(&mut a, 10, AdviceAssessment::Assessed);
    a.trial
        .match_evidence
        .push(MatchEvidence::AiAssessed { run: rid(10) });
    let root = f.root(&[&a.trial]);
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&root.reference),
        &selected(&[&a]),
    )
    .unwrap();
    assert_eq!(ids(&load), [tid(1)]);
    assert!(load.diagnostics.is_empty());
    let p = summary(&load, 1);
    assert_eq!(p.summary().match_state, MatchState::Ai);
    assert_eq!(p.summary().evidence, a.trial.match_evidence);
    assert!(p.reasons().is_empty());
}

#[test]
fn host14_ai_variant_result_mismatch_is_not_admitted_as_a_valid_prepared_trial() {
    let f = Fixture::new();
    let mut a = f.case(1);
    let b = f.case(2);
    let evidence = f.advice(&mut a, 10, AdviceAssessment::Assessed);
    *a.trial.match_evidence.last_mut().unwrap() = MatchEvidence::AiMismatch { run: rid(10) };
    a.trial.validate().unwrap();
    // Existing individual reader checks the saved run/result, while I7 must
    // additionally bind its assessment to the trial's evidence variant.
    HistoryReader::new(&f.storage)
        .read_advice(&a.trial, &evidence.run.id)
        .unwrap();
    let root = f.root(&[&a.trial, &b.trial]);
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&root.reference),
        &selected(&[&a, &b]),
    )
    .unwrap();
    assert_eq!(ids(&load), [tid(2)]);
    assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete);
    assert_eq!(load.unavailable_trial_count, 1);
    assert!(diagnostic(&load, 1, HistoryErrorKind::RelationshipMismatch));
}

#[test]
fn host15_hl1_report_over_individual_cap_does_not_exhaust_session_or_hide_neighbor() {
    let f = Fixture::new();
    let mut a = f.case(1);
    let b = f.case(2);
    let oversized = f.padded(&a.report, 2 * MIB + 1);
    assert_eq!(oversized.bytes, (2 * MIB + 1) as u64);
    oversized.validate().unwrap();
    a.replace_result(&f, oversized);
    let root = f.root(&[&a.trial, &b.trial]);
    let reader = HistoryReader::with_limits(
        &f.storage,
        HistoryLimits {
            max_nodes: 100,
            max_total_bytes: (16 * MIB) as u64,
        },
    )
    .unwrap();
    assert_eq!(
        reader.read_analysis(&a.trial, &a.run.id).unwrap_err().kind,
        HistoryErrorKind::LimitExceeded
    );
    let before = tree(&f.temp.0);
    let load = load_comparison(&reader, Some(&root.reference), &selected(&[&a, &b])).unwrap();
    assert_eq!(ids(&load), [tid(1), tid(2)]);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert_eq!(load.unavailable_trial_count, 0);
    assert!(diagnostic(&load, 1, HistoryErrorKind::LimitExceeded));
    assert_eq!(summary(&load, 1).summary().values, None);
    assert!(summary(&load, 1)
        .reasons()
        .contains(&ExclusionReason::AnalysisUnavailable));
    assert_eq!(
        summary(&load, 2)
            .summary()
            .values
            .as_ref()
            .unwrap()
            .rms_dbfs,
        SampleValue::Finite(-6.0)
    );
    assert_eq!(tree(&f.temp.0), before);
}

#[test]
fn host16_hl1_advice_dto_limit_is_local_even_though_error_is_limit_exceeded() {
    let f = Fixture::new();
    let mut a = f.case(1);
    let b = f.case(2);
    let mut evidence = f.advice(&mut a, 10, AdviceAssessment::Assessed);
    evidence.result.strengths = vec!["Synthetic strength.".into(); 9];
    assert_eq!(
        evidence.result.validate().unwrap_err().code,
        ContractErrorCode::LimitExceeded
    );
    evidence.result_ref = f.put(&evidence.result);
    assert!(evidence.result_ref.bytes < (12 * MIB) as u64);
    evidence.run.result = Some(evidence.result_ref);
    evidence.run.validate().unwrap();
    a.trial.advice.insert(rid(10), f.put(&evidence.run));
    let root = f.root(&[&a.trial, &b.trial]);
    let reader = HistoryReader::new(&f.storage);
    assert_eq!(
        reader.read_advice(&a.trial, &rid(10)).unwrap_err().kind,
        HistoryErrorKind::LimitExceeded
    );
    let load = load_comparison(&reader, Some(&root.reference), &selected(&[&a, &b])).unwrap();
    assert_eq!(ids(&load), [tid(1), tid(2)]);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert_eq!(load.unavailable_trial_count, 0);
    assert!(diagnostic(&load, 1, HistoryErrorKind::LimitExceeded));
    assert!(summary(&load, 1)
        .reasons()
        .contains(&ExclusionReason::EvidenceUnavailable));
    assert_eq!(summary(&load, 1).summary().unavailable_evidence, [rid(10)]);
    assert!(summary(&load, 1).summary().values.is_some());
    assert!(summary(&load, 2).reasons().is_empty());
}

#[test]
fn host17_hl2_cumulative_node_or_byte_budget_stops_after_completed_first_trial() {
    for nodes in [false, true] {
        let f = Fixture::new();
        let cases: Vec<_> = (1..=3).map(|n| f.case(n)).collect();
        let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
        let mut first_refs = case_refs(&root, &cases[0]);
        first_refs.push(root.reference.as_blob().clone());
        let (count, bytes) = unique(first_refs);
        assert_eq!(count, 5);
        // The third head carries a distinct local failure. It must stay unread
        // after T2's first unique object exceeds the shared cumulative budget.
        f.remove(&root.document.trials[&tid(3)].document);
        let reader = HistoryReader::with_limits(
            &f.storage,
            HistoryLimits {
                max_nodes: if nodes { count } else { 100 },
                max_total_bytes: if nodes { 16 * MIB as u64 } else { bytes },
            },
        )
        .unwrap();
        let before = tree(&f.temp.0);
        let load = load_comparison(
            &reader,
            Some(&root.reference),
            &selected(&cases.iter().collect::<Vec<_>>()),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(1)]);
        assert_eq!(load.unavailable_trial_count, 2);
        assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete);
        assert!(diagnostic(&load, 2, HistoryErrorKind::LimitExceeded));
        assert!(!load
            .diagnostics
            .iter()
            .any(|d| d.trial.as_ref() == Some(&tid(3))));
        assert!(summary(&load, 1).summary().values.is_some());
        assert_eq!(tree(&f.temp.0), before);
    }
}

#[test]
fn host18_exact_unique_node_and_byte_totals_accept_shared_original_and_report_once() {
    let f = Fixture::new();
    let a = f.case(1);
    let mut b = f.case(2);
    b.duplicate_of(&f, &a, true);
    let root = f.root(&[&a.trial, &b.trial]);
    let mut refs = vec![root.reference.as_blob().clone()];
    refs.extend(case_refs(&root, &a));
    refs.extend(case_refs(&root, &b));
    let (count, bytes) = unique(refs);
    assert_eq!(count, 7); // root + 2 heads + 1 original + 2 runs + 1 report
    let reader = HistoryReader::with_limits(
        &f.storage,
        HistoryLimits {
            max_nodes: count,
            max_total_bytes: bytes,
        },
    )
    .unwrap();
    let load = load_comparison(&reader, Some(&root.reference), &selected(&[&a, &b])).unwrap();
    assert_eq!(ids(&load), [tid(1), tid(2)]);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert!(load.diagnostics.is_empty());
    assert_eq!(
        compare(
            &load.trials,
            comparison_request(summary(&load, 1), load.duplicate_scope)
        )
        .unwrap()
        .points,
        [tid(1), tid(2)]
    );
    for limits in [
        HistoryLimits {
            max_nodes: count - 1,
            max_total_bytes: bytes,
        },
        HistoryLimits {
            max_nodes: count,
            max_total_bytes: bytes - 1,
        },
    ] {
        let reader = HistoryReader::with_limits(&f.storage, limits).unwrap();
        let load = load_comparison(&reader, Some(&root.reference), &selected(&[&a, &b])).unwrap();
        assert_eq!(ids(&load), [tid(1)]);
        assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete);
        assert_eq!(load.unavailable_trial_count, 1);
        assert!(diagnostic(&load, 2, HistoryErrorKind::LimitExceeded));
    }
}

#[test]
fn host19_cumulative_exhaustion_inside_original_analysis_or_evidence_discards_inflight_trial() {
    for stage in ["original", "run", "report", "advice run", "advice result"] {
        let f = Fixture::new();
        let a = f.case(1);
        let mut b = f.case(2);
        b.report = report(150.0);
        b.refresh(&f);
        let e = f.advice(&mut b, 10, AdviceAssessment::Assessed);
        let d = f.case(3);
        let root = f.root(&[&a.trial, &b.trial, &d.trial]);
        let mut refs = vec![root.reference.as_blob().clone()];
        refs.extend(case_refs(&root, &a));
        refs.push(root.document.trials[&tid(2)].document.clone());
        if stage != "original" {
            refs.push(b.trial.input.audio.original.clone());
        }
        if ["report", "advice run", "advice result"].contains(&stage) {
            refs.push(b.run_ref.clone());
        }
        if ["advice run", "advice result"].contains(&stage) {
            refs.push(b.report_ref.clone());
        }
        if stage == "advice result" {
            refs.push(e.run_ref.clone());
        }
        let (count, _) = unique(refs);
        let reader = HistoryReader::with_limits(
            &f.storage,
            HistoryLimits {
                max_nodes: count,
                max_total_bytes: (16 * MIB) as u64,
            },
        )
        .unwrap();
        let load =
            load_comparison(&reader, Some(&root.reference), &selected(&[&a, &b, &d])).unwrap();
        assert_eq!(ids(&load), [tid(1)], "{stage}");
        assert_eq!(load.unavailable_trial_count, 2, "{stage}");
        assert_eq!(load.duplicate_scope, DuplicateScope::Incomplete, "{stage}");
        assert!(
            diagnostic(&load, 2, HistoryErrorKind::LimitExceeded),
            "{stage}"
        );
        assert!(
            !load
                .diagnostics
                .iter()
                .any(|d| d.trial.as_ref() == Some(&tid(3))),
            "{stage}"
        );
    }
}

#[test]
fn host20_same_hash_conflicting_lengths_remain_relationship_failure_and_do_not_stop_neighbors() {
    let f = Fixture::new();
    let a = f.case(1);
    let mut b = f.case(2);
    b.duplicate_of(&f, &a, true);
    b.trial.input.audio.original.bytes += 1;
    b.trial.validate().unwrap();
    let d = f.case(3);
    let root = f.root(&[&a.trial, &b.trial, &d.trial]);
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&root.reference),
        &selected(&[&a, &b, &d]),
    )
    .unwrap();
    assert_eq!(ids(&load), [tid(1), tid(2), tid(3)]);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert_eq!(load.original_available[&tid(2)], false);
    assert!(diagnostic(&load, 2, HistoryErrorKind::RelationshipMismatch));
    assert!(summary(&load, 3).summary().values.is_some());
    let error = compare(
        &load.trials,
        comparison_request(summary(&load, 1), load.duplicate_scope),
    )
    .unwrap_err();
    assert_eq!(
        error,
        ContractError {
            code: ContractErrorCode::ReferenceMismatch,
            field: "compare.original"
        }
    );
}

#[test]
fn host21_fixed_root_is_used_even_when_current_progress_names_a_different_root() {
    let f = Fixture::new();
    let a = f.case(1);
    let b = f.case(2);
    let old = f.root(&[&a.trial]);
    let newer = f.root(&[&a.trial, &b.trial]);
    let mut progress = Progress::default();
    progress.audio_history = Some(newer.reference.clone());
    progress.japanese_drafts.insert(
        "synthetic-neighbor".into(),
        "Preserve exact synthetic draft.".into(),
    );
    // Fixture setup models another already-persisted current head. Comparison
    // receives the older immutable root and must not resolve or write Progress.
    fs::write(
        f.storage.dir.join("progress.json"),
        serde_json::to_vec(&progress).unwrap(),
    )
    .unwrap();
    fs::create_dir(f.temp.0.join("other-host")).unwrap();
    fs::write(
        f.temp.0.join("other-host/sentinel"),
        b"synthetic neighbor bytes",
    )
    .unwrap();
    let before = tree(&f.temp.0);
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&old.reference),
        &selected(&[&a]),
    )
    .unwrap();
    assert_eq!(load.root, Some(old.reference));
    assert_eq!(ids(&load), [tid(1)]);
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    assert_eq!(tree(&f.temp.0), before);
}

#[test]
fn host22_explicit_run_switch_and_cancelled_run_never_fall_back_or_add_trials() {
    let f = Fixture::new();
    let mut a = f.case(1);
    let mut alternate = a.run.clone();
    alternate.id = rid(2);
    alternate.result = Some(f.put(&report(150.0)));
    alternate.validate().unwrap();
    let alternate_ref = f.put(&alternate);
    a.trial.analysis.insert(rid(2), alternate_ref.clone());
    let mut cancelled = a.run.clone();
    cancelled.id = rid(3);
    cancelled.state = AnalysisRunState::Cancelled;
    cancelled.result = None;
    cancelled.failure = Some(FailureCode {
        domain: FailureDomain::Analysis,
        code: "synthetic_cancelled".into(),
    });
    cancelled.validate().unwrap();
    a.trial.analysis.insert(rid(3), f.put(&cancelled));
    let root = f.root(&[&a.trial]);
    let reader = HistoryReader::new(&f.storage);
    for (id, hz) in [(rid(1), 100.0), (rid(2), 150.0)] {
        let load = load_comparison(
            &reader,
            Some(&root.reference),
            &BTreeMap::from([(tid(1), id.clone())]),
        )
        .unwrap();
        assert_eq!(ids(&load), [tid(1)]);
        assert_eq!(summary(&load, 1).summary().selected_run, Some(id));
        assert_eq!(
            summary(&load, 1)
                .summary()
                .values
                .as_ref()
                .unwrap()
                .f0_median_hz,
            SampleValue::Finite(hz)
        );
    }
    let load = load_comparison(
        &reader,
        Some(&root.reference),
        &BTreeMap::from([(tid(1), rid(3))]),
    )
    .unwrap();
    assert_eq!(
        summary(&load, 1).summary().run_state,
        Some(AnalysisRunState::Cancelled)
    );
    assert_eq!(summary(&load, 1).summary().values, None);
    assert!(summary(&load, 1)
        .reasons()
        .contains(&ExclusionReason::AnalysisCancelled));
    // A broken unselected run is lazy; selecting it reports unavailable rather
    // than silently substituting the healthy R1.
    f.remove(&alternate_ref);
    let healthy = load_comparison(
        &reader,
        Some(&root.reference),
        &BTreeMap::from([(tid(1), rid(1))]),
    )
    .unwrap();
    assert!(healthy.diagnostics.is_empty());
    let broken = load_comparison(
        &reader,
        Some(&root.reference),
        &BTreeMap::from([(tid(1), rid(2))]),
    )
    .unwrap();
    assert_eq!(summary(&broken, 1).summary().selected_run, Some(rid(2)));
    assert_eq!(summary(&broken, 1).summary().values, None);
    assert!(summary(&broken, 1)
        .reasons()
        .contains(&ExclusionReason::AnalysisUnavailable));
    assert!(diagnostic(&broken, 1, HistoryErrorKind::MissingObject));
}

#[test]
fn host23_partial_missing_values_and_unknown_identity_survive_the_adapter() {
    let f = Fixture::new();
    let mut a = f.case(1);
    let b = f.case(2);
    a.report.pitch_engine = None;
    a.report.status = AnalysisStatus::Partial;
    a.report.measures.pitch = PitchMeasure {
        frames: vec![],
        median_hz: SampleValue::Missing(MissingReason::BackendUnavailable),
        p10_hz: SampleValue::Missing(MissingReason::BackendUnavailable),
        p90_hz: SampleValue::Missing(MissingReason::BackendUnavailable),
        valid_frame_fraction: SampleValue::Missing(MissingReason::BackendUnavailable),
    };
    a.report.quality = vec![Quality {
        kind: QualityKind::BackendWarning,
        fraction: None,
    }];
    a.run.state = AnalysisRunState::Partial;
    a.refresh(&f);
    let root = f.root(&[&a.trial, &b.trial]);
    let load = load_comparison(
        &HistoryReader::new(&f.storage),
        Some(&root.reference),
        &selected(&[&a, &b]),
    )
    .unwrap();
    assert!(load.diagnostics.is_empty());
    assert_eq!(load.duplicate_scope, DuplicateScope::Complete);
    let p = summary(&load, 1);
    assert!(p.cohort().is_none());
    assert!(p.reasons().contains(&ExclusionReason::Unknown(
        practice_history::compare::Condition::Engine
    )));
    assert_eq!(p.summary().run_state, Some(AnalysisRunState::Partial));
    let v = p.summary().values.as_ref().unwrap();
    assert_eq!(
        v.f0_median_hz,
        SampleValue::Missing(MissingReason::BackendUnavailable)
    );
    assert_eq!(v.rms_dbfs, SampleValue::Finite(-6.0));
    assert_eq!(v.duration_seconds, 0.1);
    assert_eq!(p.summary().quality, a.report.quality);
    assert_eq!(
        compare(
            &load.trials,
            comparison_request(summary(&load, 2), load.duplicate_scope)
        )
        .unwrap()
        .points,
        [tid(2)]
    );
}
