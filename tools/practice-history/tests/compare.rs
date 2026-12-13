//! I7-core: independent, specification-derived AH-CMP-01..10 oracles.
//! All inputs are synthetic DTOs; no files, processes, clocks or external services.
use std::collections::BTreeMap;

use acoustic_analysis::{
    AnalysisProfile, AnalysisReport, AnalysisStatus, EngineIdentity, Measures, MissingReason,
    PitchMeasure, Quality, QualityKind, SampleValue, TimedValue,
};
use practice_history::compare::*;
use practice_history::*;
use serde::de::DeserializeOwned;
use serde_json::json;

fn decoded<T: DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).expect("synthetic DTO must deserialize")
}
fn tid(n: u32) -> TrialId {
    decoded(json!(format!("12345678-1234-4234-8234-{n:012x}")))
}
fn rid(n: u32) -> RunId {
    decoded(json!(format!("abcdef01-1234-4234-8234-{n:012x}")))
}
fn hash(n: u32) -> Sha256 {
    decoded(json!(format!("{n:064x}")))
}
fn blob(n: u32) -> BlobRef {
    BlobRef {
        sha256: hash(n),
        bytes: 100,
    }
}
fn at(n: i64) -> RecordedAt {
    RecordedAt {
        utc_millis: 1_700_000_000_000 + n,
        offset_minutes: 540,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Fixture {
    trial: TrialRevision,
    run: AnalysisRun,
    report: AnalysisReport,
}

// The short hand-written track has constant values, hence each pitch quantile
// equals hz. The energy hop/window arithmetic follows the approved fixture
// definition, not comparison production code or an analysis backend.
fn report(rate: u32, channels: u16, frames: u64, hz: f64, db: SampleValue) -> AnalysisReport {
    let rms_frames = (0..frames)
        .step_by((rate / 100) as usize)
        .map(|start| TimedValue {
            time_seconds: (start + (start + u64::from(rate / 40)).min(frames)) as f64
                / (2.0 * f64::from(rate)),
            value: db.clone(),
        })
        .collect();
    AnalysisReport {
        schema_version: 1,
        metrics_version: "acoustic-metrics-v1".into(),
        library_version: "0.1.0".into(),
        profile: AnalysisProfile::v1(),
        sample_rate: rate,
        channels,
        input_frames: frames,
        pitch_engine: Some(EngineIdentity {
            name: "synthetic-pitch".into(),
            version: "1".into(),
            binary_sha256: Some(format!("{:064x}", 501)),
            script_sha256: Some(format!("{:064x}", 502)),
        }),
        status: AnalysisStatus::Complete,
        measures: Measures {
            duration_seconds: frames as f64 / f64::from(rate),
            rms_dbfs: db,
            rms_frames,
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
    fn new(n: u32) -> Self {
        let original = blob(100 + n);
        let reference = hash(201);
        let trial = TrialRevision {
            schema_version: 1,
            id: tid(n),
            revision: 1,
            previous: None,
            created_at: at(i64::from(n)),
            input: FrozenInput {
                audio: AudioSnapshot {
                    original: original.clone(),
                    format: AudioFormat::Wav,
                    rate: 8_000,
                    channels: 1,
                    frames: 800,
                    origin: Origin::CapturedWav,
                    warnings: vec![],
                },
                reference: ReferenceSnapshot {
                    text: "Synthetic sentence.".into(),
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
                    version: hash(301),
                },
            },
            claim: PracticeClaim::Practice {
                performed_at: at(i64::from(n)),
                self_speaker_confirmed_at: at(0),
                time_confirmed_at: at(0),
                duplicate_confirmed: false,
            },
            match_evidence: vec![MatchEvidence::HumanConfirmed {
                at: at(0),
                audio: original.sha256.clone(),
                reference,
            }],
            analysis: BTreeMap::from([(rid(1), blob(401))]),
            advice: BTreeMap::new(),
            reflections: vec![],
            trashed_at: None,
        };
        let run = AnalysisRun {
            schema_version: 1,
            id: rid(1),
            trial: trial.id.clone(),
            audio: original.sha256,
            pcm: hash(600 + n),
            decoder: DecoderIdentity {
                name: "synthetic-decoder".into(),
                version: "1".into(),
                binary_sha256: Some(hash(701)),
            },
            profile: AnalysisProfile::v1(),
            state: AnalysisRunState::Complete,
            started_at: at(0),
            ended_at: Some(at(1)),
            result: Some(blob(801)),
            failure: None,
        };
        Self {
            trial,
            run,
            report: report(8_000, 1, 800, 100.0, SampleValue::Finite(-6.0)),
        }
    }
    fn validate(&self) {
        self.trial.validate().expect("valid synthetic Trial");
        self.run.validate().expect("valid synthetic Run");
        self.report.validate().expect("valid synthetic Report");
    }
    fn prepare(&self) -> PreparedTrial {
        self.validate();
        prepare_trial(self.input(), []).expect("valid synthetic comparison input")
    }
    fn input(&self) -> TrialInput<'_> {
        TrialInput {
            trial: &self.trial,
            admitted_sequence: 1,
            analysis: Some(SelectedAnalysis {
                id: &self.run.id,
                read: AnalysisRead::Available {
                    run: &self.run,
                    report: Some(&self.report),
                },
            }),
        }
    }
    fn human(&mut self) {
        self.trial
            .match_evidence
            .push(MatchEvidence::HumanConfirmed {
                at: at(0),
                audio: self.trial.input.audio.original.sha256.clone(),
                reference: self.trial.input.reference.sha256.clone(),
            });
    }
    fn duplicate(&mut self, original: &Fixture, confirmed: bool) {
        self.trial.input.audio.original = original.trial.input.audio.original.clone();
        self.run.audio = original.run.audio.clone();
        self.trial.match_evidence.clear();
        self.human();
        if let PracticeClaim::Practice {
            duplicate_confirmed,
            ..
        } = &mut self.trial.claim
        {
            *duplicate_confirmed = confirmed;
        }
    }
    fn missing(&mut self, reason: MissingReason, engine_known: bool) {
        self.run.state = AnalysisRunState::Partial;
        self.report.status = AnalysisStatus::Partial;
        if !engine_known {
            self.report.pitch_engine = None;
        }
        let p = &mut self.report.measures.pitch;
        p.frames = if reason == MissingReason::Unvoiced {
            [0.03, 0.04, 0.05]
                .map(|time_seconds| TimedValue {
                    time_seconds,
                    value: SampleValue::Missing(reason),
                })
                .into()
        } else {
            vec![]
        };
        p.median_hz = SampleValue::Missing(reason);
        p.p10_hz = SampleValue::Missing(reason);
        p.p90_hz = SampleValue::Missing(reason);
        p.valid_frame_fraction = if reason == MissingReason::Unvoiced {
            SampleValue::Finite(0.0)
        } else {
            SampleValue::Missing(reason)
        };
    }
}

fn request<'a>(cohort: Option<&'a CohortKey>, current: Option<&'a TrialId>) -> CompareRequest<'a> {
    CompareRequest {
        cohort,
        current,
        duplicate_scope: DuplicateScope::Complete,
    }
}
fn assert_error<T: std::fmt::Debug>(
    value: Result<T, ContractError>,
    code: ContractErrorCode,
    field: &'static str,
) {
    assert_eq!(value.unwrap_err(), ContractError { code, field });
}

fn advice(f: &mut Fixture, n: u32, assessment: AdviceAssessment) -> EvidenceInput {
    let id = rid(n);
    f.trial.advice.insert(id.clone(), blob(900 + n));
    let (state, evidence) = match assessment {
        AdviceAssessment::Assessed => (
            AdviceRunState::Assessed,
            MatchEvidence::AiAssessed { run: id.clone() },
        ),
        AdviceAssessment::ReferenceMismatch => (
            AdviceRunState::ReferenceMismatch,
            MatchEvidence::AiMismatch { run: id.clone() },
        ),
        AdviceAssessment::Unassessable => (
            AdviceRunState::Unassessable,
            MatchEvidence::AiUnassessable { run: id.clone() },
        ),
    };
    f.trial.match_evidence.push(evidence);
    let run = AdviceRun {
        schema_version: 1,
        id: id.clone(),
        trial: f.trial.id.clone(),
        audio: f.trial.input.audio.original.sha256.clone(),
        reference: f.trial.input.reference.sha256.clone(),
        confirmed_at: at(0),
        confirmation: hash(901),
        destination: "https://synthetic.invalid".into(),
        versions: AdviceVersions {
            provider: "synthetic-provider".into(),
            prompt: "1".into(),
            parser: "1".into(),
        },
        state,
        send: SendCertainty::ResponseReceived,
        started_at: at(0),
        ended_at: Some(at(1)),
        result: Some(blob(950 + n)),
        failure: None,
    };
    let result = AdviceResult {
        schema_version: 1,
        assessment,
        heard_text: (assessment != AdviceAssessment::Unassessable)
            .then(|| "Synthetic sentence.".into()),
        summary: "Synthetic evidence.".into(),
        strengths: vec![],
        improvements: if assessment == AdviceAssessment::Assessed {
            vec![AdviceImprovement {
                reference_excerpt: "sentence".into(),
                observation: "Synthetic observation.".into(),
                practice: "Synthetic practice.".into(),
            }]
        } else {
            vec![]
        },
        unassessable_reason: (assessment == AdviceAssessment::Unassessable)
            .then(|| "Synthetic unavailable speech.".into()),
        requested_model: "synthetic-model".into(),
        requested_effort: "synthetic-effort".into(),
        actual_model: None,
        actual_effort: None,
        usage: None,
    };
    run.validate().expect("valid synthetic advice run");
    result.validate().expect("valid synthetic advice result");
    EvidenceInput {
        id,
        read: AdviceRead::Available {
            run,
            result: Some(result),
        },
    }
}

#[test]
fn cmp01_known_same_conditions_and_unset_goal_admit_both_explicit_runs() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    // Waveform, duration, creation time, origin and confirmation time may differ.
    b.trial.input.audio.frames = 1_600;
    b.trial.input.audio.origin = Origin::Imported;
    b.trial.input.capture.confirmed_at = Some(at(10_000));
    b.report = report(8_000, 1, 1_600, 120.0, SampleValue::Finite(-12.0));
    let prepared = [a.prepare(), b.prepare()];
    assert!(prepared.iter().all(|p| p.reasons().is_empty()));
    let c = compare(&prepared, request(prepared[0].cohort(), Some(&tid(2)))).unwrap();
    assert_eq!(c.points, [tid(1), tid(2)]);
    assert_eq!(c.excluded_count, 0);
    assert!(c.reason_counts.is_empty());
    for id in [tid(1), tid(2)] {
        assert_eq!(c.rows[&id].trial.summary().selected_run, Some(rid(1)));
        assert_eq!(c.rows[&id].trial.summary().match_state, MatchState::Human);
    }
    assert_eq!(c.selection.first, Some(tid(1)));
    assert_eq!(c.selection.previous, Some(tid(1)));
    assert_eq!(c.selection.current, Some(tid(2)));
}

#[test]
fn cmp02_each_valid_known_condition_difference_prevents_connection() {
    let base = Fixture::new(1).prepare();
    let cases = [
        (
            "reference text",
            ExclusionReason::Different(Condition::ReferenceText),
        ),
        (
            "reference version",
            ExclusionReason::Different(Condition::ReferenceVersion),
        ),
        ("source host", ExclusionReason::ReferenceSourceUnresolved),
        ("source id", ExclusionReason::ReferenceSourceUnresolved),
        ("goal", ExclusionReason::Different(Condition::Goal)),
        ("library", ExclusionReason::Different(Condition::Library)),
        ("engine name", ExclusionReason::Different(Condition::Engine)),
        (
            "engine version",
            ExclusionReason::Different(Condition::Engine),
        ),
        (
            "engine binary",
            ExclusionReason::Different(Condition::EngineBinary),
        ),
        (
            "engine script",
            ExclusionReason::Different(Condition::EngineScript),
        ),
        (
            "decoder name",
            ExclusionReason::Different(Condition::Decoder),
        ),
        (
            "decoder version",
            ExclusionReason::Different(Condition::Decoder),
        ),
        (
            "decoder binary",
            ExclusionReason::Different(Condition::DecoderBinary),
        ),
        ("format", ExclusionReason::Different(Condition::Format)),
        ("rate", ExclusionReason::Different(Condition::Rate)),
        ("channels", ExclusionReason::Different(Condition::Channels)),
        ("device", ExclusionReason::Different(Condition::Device)),
        ("distance", ExclusionReason::Different(Condition::Distance)),
        ("gain", ExclusionReason::Different(Condition::Gain)),
        (
            "environment",
            ExclusionReason::Different(Condition::Environment),
        ),
    ];
    for (case, reason) in cases {
        let mut f = Fixture::new(2);
        match case {
            "reference text" => {
                f.trial.input.reference.text = "Other synthetic text.".into();
                f.trial.input.reference.sha256 = hash(202);
                f.trial.match_evidence.clear();
                f.human();
            }
            "reference version" => {
                f.trial.input.reference.source.as_mut().unwrap().version = "2".into()
            }
            "source host" => {
                f.trial.input.reference.source.as_mut().unwrap().host = "other-host".into()
            }
            "source id" => f.trial.input.reference.source.as_mut().unwrap().id = "other-id".into(),
            "goal" => {
                f.trial.input.goal = Some(GoalSnapshot {
                    text: "Synthetic goal.".into(),
                    version: hash(203),
                })
            }
            "library" => f.report.library_version = "0.2.0".into(),
            "engine name" => f.report.pitch_engine.as_mut().unwrap().name = "other-engine".into(),
            "engine version" => f.report.pitch_engine.as_mut().unwrap().version = "2".into(),
            "engine binary" => {
                f.report.pitch_engine.as_mut().unwrap().binary_sha256 =
                    Some(format!("{:064x}", 503))
            }
            "engine script" => {
                f.report.pitch_engine.as_mut().unwrap().script_sha256 =
                    Some(format!("{:064x}", 504))
            }
            "decoder name" => f.run.decoder.name = "other-decoder".into(),
            "decoder version" => f.run.decoder.version = "2".into(),
            "decoder binary" => f.run.decoder.binary_sha256 = Some(hash(702)),
            "format" => {
                f.trial.input.audio.format = AudioFormat::Mp3;
                f.trial.input.audio.origin = Origin::Imported;
            }
            "rate" => {
                f.trial.input.audio.rate = 16_000;
                f.trial.input.audio.frames = 1_600;
                f.report = report(16_000, 1, 1_600, 100.0, SampleValue::Finite(-6.0));
            }
            "channels" => {
                f.trial.input.audio.channels = 2;
                f.report.channels = 2;
            }
            "device" => f.trial.input.capture.device = Some("other microphone".into()),
            "distance" => f.trial.input.capture.distance = Some("30 cm".into()),
            "gain" => f.trial.input.capture.gain = Some("other gain".into()),
            "environment" => f.trial.input.capture.environment = Some("other room".into()),
            _ => unreachable!(),
        }
        if ["device", "distance", "gain", "environment"].contains(&case) {
            f.trial.input.capture.version = hash(302);
        }
        let prepared = [base.clone(), f.prepare()];
        let c = compare(&prepared, request(base.cohort(), None)).unwrap();
        assert_eq!(c.points, [tid(1)], "{case}");
        assert_eq!(c.rows[&tid(2)].reasons, [reason], "{case}");
        assert!(c.rows[&tid(2)].trial.summary().values.is_some(), "{case}");
        assert_eq!(
            c.rows[&tid(2)].trial.summary().original,
            f.trial.input.audio.original,
            "{case}"
        );
    }
}

#[test]
fn cmp02_unknown_identity_and_capture_never_become_known_by_equality() {
    let known = Fixture::new(1).prepare();
    for (case, condition) in [
        ("source", Condition::ReferenceSource),
        ("engine", Condition::Engine),
        ("engine name", Condition::Engine),
        ("engine version", Condition::Engine),
        ("engine binary", Condition::EngineBinary),
        ("engine script", Condition::EngineScript),
        ("decoder binary", Condition::DecoderBinary),
        ("device", Condition::Device),
        ("distance", Condition::Distance),
        ("gain", Condition::Gain),
        ("environment", Condition::Environment),
        ("confirmation", Condition::CaptureConfirmation),
    ] {
        let mut f = Fixture::new(2);
        match case {
            "source" => f.trial.input.reference.source = None,
            "engine" => f.report.pitch_engine = None,
            "engine name" => f.report.pitch_engine.as_mut().unwrap().name = " ".into(),
            "engine version" => f.report.pitch_engine.as_mut().unwrap().version = " ".into(),
            "engine binary" => f.report.pitch_engine.as_mut().unwrap().binary_sha256 = None,
            "engine script" => f.report.pitch_engine.as_mut().unwrap().script_sha256 = None,
            "decoder binary" => f.run.decoder.binary_sha256 = None,
            "device" => f.trial.input.capture.device = None,
            "distance" => f.trial.input.capture.distance = None,
            "gain" => f.trial.input.capture.gain = None,
            "environment" => f.trial.input.capture.environment = None,
            "confirmation" => f.trial.input.capture.confirmed_at = None,
            _ => unreachable!(),
        }
        let p = f.prepare();
        assert!(p.cohort().is_none(), "{case}");
        assert!(
            p.reasons().contains(&ExclusionReason::Unknown(condition)),
            "{case}"
        );
        let prepared = [p.clone()];
        let c = compare(&prepared, request(known.cohort(), None)).unwrap();
        assert!(c.points.is_empty(), "{case}");
        assert_eq!(c.excluded_count, 1);
        assert_eq!(
            c.rows[&tid(2)]
                .trial
                .summary()
                .values
                .as_ref()
                .unwrap()
                .f0_median_hz,
            SampleValue::Finite(100.0)
        );
        assert_eq!(p, prepared[0]);
    }
}

#[test]
fn cmp02_unsupported_profile_metrics_and_schema_are_contract_failures() {
    for case in ["profile", "metrics", "schema"] {
        let mut f = Fixture::new(1);
        match case {
            "profile" => {
                f.run.profile.pitch.floor_hz = 60.0;
                f.report.profile = f.run.profile.clone();
                assert!(f.run.validate().is_err());
            }
            "metrics" => f.report.metrics_version = "acoustic-metrics-v2".into(),
            "schema" => f.report.schema_version = 2,
            _ => unreachable!(),
        }
        assert!(f.report.validate().is_err(), "{case}");
        assert!(prepare_trial(f.input(), []).is_err(), "{case}");
    }
}

#[test]
fn cmp02_noncanonical_engine_hashes_are_rejected_without_echoing_input() {
    for script in [false, true] {
        for bad in [
            "g".repeat(64),
            "A".repeat(64),
            "synthetic-secret-hash".into(),
        ] {
            let mut f = Fixture::new(1);
            let engine = f.report.pitch_engine.as_mut().unwrap();
            if script {
                engine.script_sha256 = Some(bad.clone());
            } else {
                engine.binary_sha256 = Some(bad.clone());
            }
            // Report validation alone does not validate external engine hashes.
            f.validate();
            let e = prepare_trial(f.input(), []).unwrap_err();
            assert_eq!(e.code, ContractErrorCode::InvalidHash);
            assert!(!format!("{e:?}").contains(&bad));
        }
    }
}

#[test]
fn cmp02_capture_version_must_agree_with_known_capture_contents() {
    let a = Fixture::new(1).prepare();
    for same_contents in [false, true] {
        let mut f = Fixture::new(2);
        if same_contents {
            f.trial.input.capture.version = hash(999);
        } else {
            f.trial.input.capture.device = Some("different microphone".into());
        }
        let prepared = [a.clone(), f.prepare()];
        assert_error(
            compare(&prepared, request(a.cohort(), None)),
            ContractErrorCode::ReferenceMismatch,
            "compare.capture",
        );
    }
}

#[test]
fn cmp03_match_states_preserve_sources_and_mismatch_under_both_orders() {
    for (human, assessments, state, reason) in [
        (
            false,
            vec![],
            MatchState::Unconfirmed,
            Some(ExclusionReason::MatchUnconfirmed),
        ),
        (true, vec![], MatchState::Human, None),
        (
            false,
            vec![AdviceAssessment::Assessed],
            MatchState::Ai,
            None,
        ),
        (
            true,
            vec![AdviceAssessment::Assessed],
            MatchState::HumanAndAi,
            None,
        ),
        (
            false,
            vec![AdviceAssessment::ReferenceMismatch],
            MatchState::Mismatch,
            Some(ExclusionReason::MatchMismatch),
        ),
        (
            false,
            vec![AdviceAssessment::Unassessable],
            MatchState::Unconfirmed,
            Some(ExclusionReason::MatchUnconfirmed),
        ),
        (
            true,
            vec![AdviceAssessment::Unassessable],
            MatchState::Human,
            None,
        ),
        (
            true,
            vec![AdviceAssessment::ReferenceMismatch],
            MatchState::Conflict,
            Some(ExclusionReason::MatchConflict),
        ),
        (
            false,
            vec![
                AdviceAssessment::Assessed,
                AdviceAssessment::ReferenceMismatch,
            ],
            MatchState::Conflict,
            Some(ExclusionReason::MatchConflict),
        ),
        (
            false,
            vec![
                AdviceAssessment::ReferenceMismatch,
                AdviceAssessment::Assessed,
            ],
            MatchState::Conflict,
            Some(ExclusionReason::MatchConflict),
        ),
        (
            false,
            vec![
                AdviceAssessment::ReferenceMismatch,
                AdviceAssessment::Assessed,
                AdviceAssessment::Assessed,
            ],
            MatchState::Conflict,
            Some(ExclusionReason::MatchConflict),
        ),
    ] {
        let mut f = Fixture::new(1);
        if !human {
            f.trial.match_evidence.clear();
        }
        let evidence: Vec<_> = assessments
            .into_iter()
            .enumerate()
            .map(|(i, a)| advice(&mut f, i as u32 + 10, a))
            .collect();
        f.validate();
        let sources = f.trial.match_evidence.clone();
        let p = prepare_trial(f.input(), evidence).unwrap();
        assert_eq!(p.summary().match_state, state);
        assert_eq!(p.summary().evidence, sources);
        assert_eq!(p.reasons(), reason.as_slice());
        let prepared = [p];
        let c = compare(&prepared, request(prepared[0].cohort(), None)).unwrap();
        assert_eq!(
            c.points,
            if reason.is_none() {
                vec![tid(1)]
            } else {
                vec![]
            }
        );
    }
    // Human confirmation added after a mismatch must also preserve the denial.
    let mut f = Fixture::new(1);
    f.trial.match_evidence.clear();
    let e = advice(&mut f, 10, AdviceAssessment::ReferenceMismatch);
    f.human();
    let p = prepare_trial(f.input(), [e]).unwrap();
    assert_eq!(p.summary().match_state, MatchState::Conflict);
    assert_eq!(p.summary().evidence, f.trial.match_evidence);
}

#[test]
fn cmp03_unavailable_evidence_preserves_known_conflict_and_excludes_human_positive() {
    for conflict in [false, true] {
        let mut f = Fixture::new(1);
        let mut inputs = vec![];
        if conflict {
            inputs.push(advice(&mut f, 10, AdviceAssessment::ReferenceMismatch));
        }
        let _unread = advice(&mut f, 11, AdviceAssessment::Assessed);
        inputs.push(EvidenceInput {
            id: rid(11),
            read: AdviceRead::Unavailable,
        });
        let p = prepare_trial(f.input(), inputs).unwrap();
        assert_eq!(
            p.summary().match_state,
            if conflict {
                MatchState::Conflict
            } else {
                MatchState::Human
            }
        );
        assert_eq!(p.summary().unavailable_evidence, [rid(11)]);
        assert!(p.reasons().contains(&ExclusionReason::EvidenceUnavailable));
        if conflict {
            assert!(p.reasons().contains(&ExclusionReason::MatchConflict));
        }
        assert_eq!(p.summary().evidence, f.trial.match_evidence);
        let prepared = [p];
        assert!(compare(&prepared, request(prepared[0].cohort(), None))
            .unwrap()
            .points
            .is_empty());
    }
}

#[test]
fn cmp03_evidence_iterator_must_cover_exactly_the_referenced_ids_once() {
    let mut f = Fixture::new(1);
    let _e = advice(&mut f, 10, AdviceAssessment::Assessed);
    assert_error(
        prepare_trial(f.input(), []),
        ContractErrorCode::ReferenceMismatch,
        "compare.evidence",
    );
    let input = || EvidenceInput {
        id: rid(10),
        read: AdviceRead::Unavailable,
    };
    assert_error(
        prepare_trial(f.input(), [input(), input()]),
        ContractErrorCode::Conflict,
        "compare.evidence",
    );
    assert_error(
        prepare_trial(
            f.input(),
            [
                input(),
                EvidenceInput {
                    id: rid(11),
                    read: AdviceRead::Unavailable,
                },
            ],
        ),
        ContractErrorCode::ReferenceMismatch,
        "compare.evidence",
    );
    let no_ai = Fixture::new(2);
    assert_error(
        prepare_trial(no_ai.input(), [input()]),
        ContractErrorCode::ReferenceMismatch,
        "compare.evidence",
    );
}

#[test]
fn cmp03_ai_bindings_assessment_and_quote_must_match_the_saved_trial() {
    for case in [
        "id",
        "trial",
        "audio",
        "reference",
        "state",
        "assessment",
        "result missing",
        "quote",
        "variant",
    ] {
        let mut f = Fixture::new(1);
        let mut e = advice(&mut f, 10, AdviceAssessment::Assessed);
        if case == "variant" {
            f.trial
                .match_evidence
                .push(MatchEvidence::AiMismatch { run: rid(10) });
        }
        if let AdviceRead::Available { run, result } = &mut e.read {
            match case {
                "id" => run.id = rid(11),
                "trial" => run.trial = tid(2),
                "audio" => run.audio = hash(999),
                "reference" => run.reference = hash(999),
                "state" => run.state = AdviceRunState::ReferenceMismatch,
                "assessment" => {
                    let r = result.as_mut().unwrap();
                    r.assessment = AdviceAssessment::ReferenceMismatch;
                    r.improvements.clear();
                }
                "result missing" => {
                    *result = None;
                }
                "quote" => {
                    result.as_mut().unwrap().improvements[0].reference_excerpt =
                        "Absent quote".into()
                }
                "variant" => (),
                _ => unreachable!(),
            }
            run.validate().unwrap();
            if let Some(r) = result {
                r.validate().unwrap();
            }
        }
        f.validate();
        assert_error(
            prepare_trial(f.input(), [e]),
            ContractErrorCode::ReferenceMismatch,
            "compare.evidence",
        );
    }
}

#[test]
fn cmp03_repeated_same_variant_uses_one_validated_advice_without_losing_sources() {
    let mut f = Fixture::new(1);
    f.trial.match_evidence.clear();
    let e = advice(&mut f, 10, AdviceAssessment::Assessed);
    f.trial
        .match_evidence
        .push(MatchEvidence::AiAssessed { run: rid(10) });
    f.validate();
    let p = prepare_trial(f.input(), [e]).unwrap();
    assert_eq!(p.summary().match_state, MatchState::Ai);
    assert_eq!(p.summary().evidence, f.trial.match_evidence);
    assert!(p.reasons().is_empty());
}

#[test]
fn cmp04_known_unvoiced_partial_remains_a_point_with_missing_f0_and_valid_rms() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    b.missing(MissingReason::Unvoiced, true);
    let d = Fixture::new(3);
    let prepared = [a.prepare(), b.prepare(), d.prepare()];
    let c = compare(&prepared, request(prepared[0].cohort(), None)).unwrap();
    assert_eq!(c.points, [tid(1), tid(2), tid(3)]);
    let middle = c.rows[&tid(2)].trial.summary();
    assert_eq!(middle.run_state, Some(AnalysisRunState::Partial));
    let v = middle.values.as_ref().unwrap();
    assert_eq!(
        v.f0_median_hz,
        SampleValue::Missing(MissingReason::Unvoiced)
    );
    assert_eq!(v.f0_p10_hz, SampleValue::Missing(MissingReason::Unvoiced));
    assert_eq!(v.f0_p90_hz, SampleValue::Missing(MissingReason::Unvoiced));
    assert_eq!(v.f0_valid_fraction, SampleValue::Finite(0.0));
    assert_eq!(v.rms_dbfs, SampleValue::Finite(-6.0));
    assert_eq!(v.duration_seconds, 0.1);
    // Adjacency is inspected before dropping missing values: neither F0 pair
    // can connect; both RMS pairs can connect. Rendering remains I8 acceptance.
    let adjacent: Vec<_> = c
        .points
        .windows(2)
        .map(|pair| {
            let left = c.rows[&pair[0]].trial.summary().values.as_ref().unwrap();
            let right = c.rows[&pair[1]].trial.summary().values.as_ref().unwrap();
            (
                matches!(
                    (&left.f0_median_hz, &right.f0_median_hz),
                    (SampleValue::Finite(_), SampleValue::Finite(_))
                ),
                matches!(
                    (&left.rms_dbfs, &right.rms_dbfs),
                    (SampleValue::Finite(_), SampleValue::Finite(_))
                ),
            )
        })
        .collect();
    assert_eq!(adjacent, [(false, true), (false, true)]);
}

#[test]
fn cmp04_complete_report_may_contain_unvoiced_frames() {
    let mut f = Fixture::new(1);
    f.report.measures.pitch.frames[1].value = SampleValue::Missing(MissingReason::Unvoiced);
    f.report.measures.pitch.valid_frame_fraction = SampleValue::Finite(2.0 / 3.0);
    let p = f.prepare();
    assert!(p.reasons().is_empty());
    let v = p.summary().values.as_ref().unwrap();
    assert_eq!(v.f0_median_hz, SampleValue::Finite(100.0));
    assert_eq!(v.f0_valid_fraction, SampleValue::Finite(2.0 / 3.0));
}

#[test]
fn cmp05_backend_unavailable_is_partial_with_values_but_unknown_engine() {
    let mut f = Fixture::new(1);
    f.missing(MissingReason::BackendUnavailable, false);
    let p = f.prepare();
    assert_eq!(p.reasons(), [ExclusionReason::Unknown(Condition::Engine)]);
    assert!(p.cohort().is_none());
    assert_eq!(p.summary().run_state, Some(AnalysisRunState::Partial));
    let v = p.summary().values.as_ref().unwrap();
    assert_eq!(
        v.f0_median_hz,
        SampleValue::Missing(MissingReason::BackendUnavailable)
    );
    assert_eq!(
        v.f0_valid_fraction,
        SampleValue::Missing(MissingReason::BackendUnavailable)
    );
    assert_eq!(v.rms_dbfs, SampleValue::Finite(-6.0));
}

#[test]
fn cmp05_short_input_preserves_missing_reason_and_does_not_invent_engine() {
    let mut f = Fixture::new(1);
    f.trial.input.audio.frames = 400;
    f.report = report(8_000, 1, 400, 100.0, SampleValue::Finite(-6.0));
    f.missing(MissingReason::TooShort, false);
    let p = f.prepare();
    assert_eq!(p.reasons(), [ExclusionReason::Unknown(Condition::Engine)]);
    let v = p.summary().values.as_ref().unwrap();
    assert_eq!(
        v.f0_median_hz,
        SampleValue::Missing(MissingReason::TooShort)
    );
    assert_eq!(v.duration_seconds, 0.05);
    assert_eq!(v.rms_dbfs, SampleValue::Finite(-6.0));
}

#[test]
fn cmp06_explicit_reanalysis_switch_changes_values_without_adding_a_trial() {
    let mut f = Fixture::new(1);
    f.trial.analysis.insert(rid(2), blob(402));
    let a = f.prepare();
    let mut run2 = f.run.clone();
    run2.id = rid(2);
    run2.result = Some(blob(802));
    let report2 = report(8_000, 1, 800, 150.0, SampleValue::Finite(-9.0));
    run2.validate().unwrap();
    report2.validate().unwrap();
    let b = prepare_trial(
        TrialInput {
            trial: &f.trial,
            admitted_sequence: 1,
            analysis: Some(SelectedAnalysis {
                id: &run2.id,
                read: AnalysisRead::Available {
                    run: &run2,
                    report: Some(&report2),
                },
            }),
        },
        [],
    )
    .unwrap();
    for (p, run_id, hz, db) in [(a, rid(1), 100.0, -6.0), (b, rid(2), 150.0, -9.0)] {
        let prepared = [p];
        let c = compare(&prepared, request(prepared[0].cohort(), Some(&tid(1)))).unwrap();
        assert_eq!(c.points, [tid(1)]);
        assert_eq!(c.practice_order, [tid(1)]);
        assert_eq!(c.rows[&tid(1)].trial.summary().selected_run, Some(run_id));
        let v = c.rows[&tid(1)].trial.summary().values.as_ref().unwrap();
        assert_eq!(v.f0_median_hz, SampleValue::Finite(hz));
        assert_eq!(v.rms_dbfs, SampleValue::Finite(db));
    }
    assert_eq!(f.trial.analysis.len(), 2);
}

#[test]
fn cmp06_unselected_and_unavailable_runs_do_not_fall_back_to_saved_success() {
    let f = Fixture::new(1);
    for unavailable in [false, true] {
        let p = prepare_trial(
            TrialInput {
                trial: &f.trial,
                admitted_sequence: 1,
                analysis: unavailable.then(|| SelectedAnalysis {
                    id: &f.run.id,
                    read: AnalysisRead::Unavailable,
                }),
            },
            [],
        )
        .unwrap();
        assert_eq!(p.summary().selected_run, unavailable.then(|| rid(1)));
        assert_eq!(p.summary().run_state, None);
        assert_eq!(p.summary().values, None);
        assert!(p.reasons().contains(&if unavailable {
            ExclusionReason::AnalysisUnavailable
        } else {
            ExclusionReason::RunNotSelected
        }));
    }
}

#[test]
fn cmp06_running_and_each_terminal_failure_keep_distinct_states_and_reasons() {
    for (state, reason) in [
        (AnalysisRunState::Running, ExclusionReason::AnalysisRunning),
        (AnalysisRunState::Failed, ExclusionReason::AnalysisFailed),
        (
            AnalysisRunState::Cancelled,
            ExclusionReason::AnalysisCancelled,
        ),
        (
            AnalysisRunState::TimedOut,
            ExclusionReason::AnalysisTimedOut,
        ),
        (
            AnalysisRunState::Interrupted,
            ExclusionReason::AnalysisInterrupted,
        ),
    ] {
        let mut f = Fixture::new(1);
        f.run.state = state;
        f.run.result = None;
        f.run.ended_at = (state != AnalysisRunState::Running).then(|| at(1));
        f.run.failure = (state != AnalysisRunState::Running).then(|| FailureCode {
            domain: FailureDomain::Analysis,
            code: "synthetic_failure".into(),
        });
        f.run.validate().unwrap();
        let mut input = f.input();
        input.analysis.as_mut().unwrap().read = AnalysisRead::Available {
            run: &f.run,
            report: None,
        };
        let p = prepare_trial(input, []).unwrap();
        assert_eq!(p.summary().run_state, Some(state));
        assert_eq!(p.summary().values, None);
        assert!(p.reasons().contains(&reason));
        // A terminal failure cannot be made successful by attaching a report.
        assert!(prepare_trial(f.input(), []).is_err());
    }
}

#[test]
fn cmp06_success_requires_both_result_reference_and_report() {
    for partial in [false, true] {
        let mut f = Fixture::new(1);
        if partial {
            f.missing(MissingReason::Unvoiced, true);
        }
        let mut input = f.input();
        input.analysis.as_mut().unwrap().read = AnalysisRead::Available {
            run: &f.run,
            report: None,
        };
        assert!(prepare_trial(input, []).is_err());
        f.run.result = None;
        assert!(f.run.validate().is_err());
        assert!(prepare_trial(f.input(), []).is_err());
    }
}

#[test]
fn cmp06_analysis_membership_audio_and_report_relationships_are_enforced() {
    for case in [
        "selected membership",
        "run id",
        "trial",
        "audio",
        "rate",
        "channels",
        "frames",
        "status",
        "report invalid",
    ] {
        let mut f = Fixture::new(1);
        match case {
            "selected membership" => {
                f.trial.analysis.clear();
            }
            "run id" => {
                f.trial.analysis.insert(rid(2), blob(402));
                f.run.id = rid(2);
            }
            "trial" => f.run.trial = tid(2),
            "audio" => f.run.audio = hash(999),
            "rate" => f.report = report(16_000, 1, 1_600, 100.0, SampleValue::Finite(-6.0)),
            "channels" => f.report.channels = 2,
            "frames" => f.report = report(8_000, 1, 1_600, 100.0, SampleValue::Finite(-6.0)),
            "status" => f.run.state = AnalysisRunState::Partial,
            "report invalid" => f.report.measures.duration_seconds = 99.0,
            _ => unreachable!(),
        }
        f.trial.validate().unwrap();
        f.run.validate().unwrap();
        if case != "report invalid" {
            f.report.validate().unwrap();
        }
        let selected = rid(1);
        let input = TrialInput {
            trial: &f.trial,
            admitted_sequence: 1,
            analysis: Some(SelectedAnalysis {
                id: &selected,
                read: AnalysisRead::Available {
                    run: &f.run,
                    report: Some(&f.report),
                },
            }),
        };
        if case == "report invalid" {
            assert_error(
                prepare_trial(input, []),
                ContractErrorCode::InvalidValue,
                "compare.report",
            );
        } else {
            assert_error(
                prepare_trial(input, []),
                ContractErrorCode::ReferenceMismatch,
                "compare.analysis",
            );
        }
    }
}

#[test]
fn cmp06_prepare_rejects_invalid_dto_and_nonpositive_save_sequence() {
    let f = Fixture::new(1);
    let mut input = f.input();
    input.admitted_sequence = 0;
    assert_error(
        prepare_trial(input, []),
        ContractErrorCode::InvalidValue,
        "compare.admitted_sequence",
    );
    for case in [
        "trial id",
        "run id",
        "audio hash",
        "human binding",
        "schema",
    ] {
        let mut f = Fixture::new(1);
        match case {
            "trial id" => f.trial.id = decoded(json!("synthetic-invalid-id")),
            "run id" => f.run.id = decoded(json!("synthetic-invalid-id")),
            "audio hash" => {
                f.trial.input.audio.original.sha256 = decoded(json!("synthetic-invalid-hash"))
            }
            "human binding" => {
                if let MatchEvidence::HumanConfirmed { audio, .. } = &mut f.trial.match_evidence[0]
                {
                    *audio = hash(999);
                }
            }
            "schema" => f.trial.schema_version = 2,
            _ => unreachable!(),
        }
        assert!(prepare_trial(f.input(), []).is_err(), "{case}");
    }
}

#[test]
fn cmp07_order_uses_utc_then_save_sequence_then_id_and_ignores_future_points() {
    let mut fs: Vec<_> = (1..=4).map(Fixture::new).collect();
    for f in &mut fs {
        if let PracticeClaim::Practice { performed_at, .. } = &mut f.trial.claim {
            *performed_at = at(0);
        }
    }
    if let PracticeClaim::Practice { performed_at, .. } = &mut fs[0].trial.claim {
        performed_at.offset_minutes = -600;
    }
    if let PracticeClaim::Practice { performed_at, .. } = &mut fs[1].trial.claim {
        performed_at.offset_minutes = 720;
    }
    let mut prepared = vec![];
    for (index, sequence) in [(3, 3), (2, 2), (1, 1), (0, 2)] {
        fs[index].validate();
        let mut input = fs[index].input();
        input.admitted_sequence = sequence;
        prepared.push(prepare_trial(input, []).unwrap());
    }
    let expected = vec![tid(2), tid(1), tid(3), tid(4)];
    let c = compare(&prepared, request(prepared[0].cohort(), Some(&tid(3)))).unwrap();
    assert_eq!(c.practice_order, expected);
    assert_eq!(c.points, [tid(2), tid(1), tid(3), tid(4)]);
    assert_eq!(
        c.selection,
        Selection {
            first: Some(tid(2)),
            previous: Some(tid(1)),
            current: Some(tid(3))
        }
    );
    assert_eq!(
        c.rows[&tid(1)]
            .trial
            .summary()
            .performed_at
            .unwrap()
            .offset_minutes,
        -600
    );
    prepared.reverse();
    let shuffled = compare(&prepared, request(prepared[0].cohort(), Some(&tid(3)))).unwrap();
    assert_eq!(shuffled.points, expected);
    assert_eq!(shuffled.selection.previous, Some(tid(1)));
}

#[test]
fn cmp07_zero_one_two_and_unspecified_current_have_explicit_selection() {
    let empty = compare(&[], request(None, None)).unwrap();
    assert!(empty.rows.is_empty());
    assert!(empty.points.is_empty());
    assert!(empty.practice_order.is_empty());
    assert_eq!(empty.selection, Selection::default());
    assert_eq!(empty.excluded_count, 0);
    for count in [1, 2] {
        let prepared: Vec<_> = (1..=count).map(|n| Fixture::new(n).prepare()).collect();
        let c = compare(&prepared, request(prepared[0].cohort(), Some(&tid(count)))).unwrap();
        assert_eq!(c.selection.first, Some(tid(1)));
        assert_eq!(c.selection.previous, (count == 2).then(|| tid(1)));
        assert_eq!(c.selection.current, Some(tid(count)));
        let no_current = compare(&prepared, request(prepared[0].cohort(), None)).unwrap();
        assert_eq!(no_current.selection, Selection::default());
        assert_eq!(no_current.points.len(), count as usize);
        let no_cohort = compare(&prepared, request(None, None)).unwrap();
        assert!(no_cohort.points.is_empty());
        assert_eq!(no_cohort.excluded_count, count as usize);
        assert_eq!(
            no_cohort.reason_counts[&ExclusionReason::NoCohortSelected],
            count as usize
        );
    }
}

#[test]
fn cmp07_unknown_or_excluded_current_is_a_request_error() {
    let mut f = Fixture::new(1);
    let known = f.prepare();
    f.trial.trashed_at = Some(at(2));
    let prepared = [f.prepare()];
    for id in [tid(1), tid(99)] {
        assert_error(
            compare(&prepared, request(known.cohort(), Some(&id))),
            ContractErrorCode::ReferenceMismatch,
            "compare.current",
        );
    }
    assert_error(
        compare(&[], request(None, Some(&tid(1)))),
        ContractErrorCode::ReferenceMismatch,
        "compare.current",
    );
}

#[test]
fn cmp08_original_false_and_later_confirmed_duplicate_remain_two_trials() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    b.duplicate(&a, true);
    let prepared = [b.prepare(), a.prepare()];
    let c = compare(&prepared, request(prepared[0].cohort(), Some(&tid(2)))).unwrap();
    assert_eq!(c.points, [tid(1), tid(2)]);
    for id in [tid(1), tid(2)] {
        assert_eq!(
            c.rows[&id].duplicates,
            DuplicateSummary {
                records_with_same_bytes: 2,
                unconfirmed_practice_records: 1
            }
        );
        assert!(c.rows[&id].reasons.is_empty());
    }
    assert_eq!(
        c.rows[&tid(1)].trial.summary().duplicate_confirmed,
        Some(false)
    );
    assert_eq!(
        c.rows[&tid(2)].trial.summary().duplicate_confirmed,
        Some(true)
    );
}

#[test]
fn cmp08_multiple_unconfirmed_duplicates_are_ambiguous_without_erasing_confirmed_one() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    let mut d = Fixture::new(3);
    b.duplicate(&a, false);
    d.duplicate(&a, true);
    let prepared = [b.prepare(), d.prepare(), a.prepare()];
    let before = prepared.clone();
    let c = compare(&prepared, request(prepared[0].cohort(), None)).unwrap();
    assert_eq!(c.points, [tid(3)]);
    assert_eq!(c.practice_order, [tid(1), tid(2), tid(3)]);
    assert_eq!(c.excluded_count, 2);
    assert_eq!(c.reason_counts[&ExclusionReason::AmbiguousDuplicate], 2);
    for id in [tid(1), tid(2)] {
        assert_eq!(c.rows[&id].reasons, [ExclusionReason::AmbiguousDuplicate]);
    }
    assert_eq!(
        c.rows[&tid(3)].trial.summary().duplicate_confirmed,
        Some(true)
    );
    assert_eq!(
        c.rows[&tid(3)].duplicates,
        DuplicateSummary {
            records_with_same_bytes: 3,
            unconfirmed_practice_records: 2
        }
    );
    assert_eq!(prepared, before);
}

#[test]
fn cmp09_reference_and_trash_remain_in_inventory_with_separate_exclusion_counts() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    b.duplicate(&a, false);
    b.trial.claim = PracticeClaim::Reference;
    b.trial.trashed_at = Some(at(5));
    let mut d = Fixture::new(3);
    d.duplicate(&a, true);
    d.trial.trashed_at = Some(at(5));
    let prepared = [d.prepare(), b.prepare(), a.prepare()];
    let c = compare(&prepared, request(prepared[0].cohort(), None)).unwrap();
    assert_eq!(c.points, [tid(1)]);
    assert_eq!(c.practice_order, [tid(1), tid(3)]);
    assert_eq!(c.reference_order, [tid(2)]);
    assert_eq!(c.rows[&tid(2)].trial.summary().duplicate_confirmed, None);
    assert_eq!(
        c.rows[&tid(1)].duplicates,
        DuplicateSummary {
            records_with_same_bytes: 3,
            unconfirmed_practice_records: 1
        }
    );
    assert_eq!(c.excluded_count, 2);
    assert_eq!(c.reason_counts[&ExclusionReason::ReferenceAudio], 1);
    assert_eq!(c.reason_counts[&ExclusionReason::Trashed], 2);
    assert_eq!(c.reason_counts.values().sum::<usize>(), 3);
    assert_eq!(c.rows[&tid(2)].reasons.len(), 2);
}

#[test]
fn cmp09_trashed_and_unselected_unconfirmed_records_still_expose_duplicate_ambiguity() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    b.duplicate(&a, false);
    b.trial.trashed_at = Some(at(5));
    let hidden = prepare_trial(
        TrialInput {
            trial: &b.trial,
            admitted_sequence: 2,
            analysis: None,
        },
        [],
    )
    .unwrap();
    let prepared = [a.prepare(), hidden];
    let c = compare(&prepared, request(prepared[0].cohort(), None)).unwrap();
    assert!(c.points.is_empty());
    assert_eq!(
        c.rows[&tid(1)].reasons,
        [ExclusionReason::AmbiguousDuplicate]
    );
    assert!(c.rows[&tid(2)]
        .reasons
        .contains(&ExclusionReason::AmbiguousDuplicate));
    assert!(c.rows[&tid(2)]
        .reasons
        .contains(&ExclusionReason::RunNotSelected));
    assert!(c.rows[&tid(2)].reasons.contains(&ExclusionReason::Trashed));
    assert_eq!(c.rows[&tid(1)].duplicates.unconfirmed_practice_records, 2);
}

#[test]
fn cmp09_incomplete_inventory_excludes_every_row_but_keeps_individual_values() {
    let prepared = [Fixture::new(1).prepare(), Fixture::new(2).prepare()];
    let c = compare(
        &prepared,
        CompareRequest {
            duplicate_scope: DuplicateScope::Incomplete,
            ..request(prepared[0].cohort(), None)
        },
    )
    .unwrap();
    assert!(c.points.is_empty());
    assert_eq!(c.excluded_count, 2);
    assert_eq!(
        c.reason_counts[&ExclusionReason::DuplicateScopeIncomplete],
        2
    );
    for row in c.rows.values() {
        assert_eq!(row.reasons, [ExclusionReason::DuplicateScopeIncomplete]);
        assert_eq!(
            row.trial.summary().values.as_ref().unwrap().rms_dbfs,
            SampleValue::Finite(-6.0)
        );
    }
}

#[test]
fn cmp09_duplicate_trial_ids_and_same_hash_different_byte_lengths_are_errors() {
    let a = Fixture::new(1);
    let p = a.prepare();
    let twice = [p.clone(), p.clone()];
    assert_error(
        compare(&twice, request(p.cohort(), None)),
        ContractErrorCode::Conflict,
        "compare.trial_id",
    );
    let mut b = Fixture::new(2);
    b.duplicate(&a, true);
    b.trial.input.audio.original.bytes += 1;
    let prepared = [p.clone(), b.prepare()];
    assert_error(
        compare(&prepared, request(p.cohort(), None)),
        ContractErrorCode::ReferenceMismatch,
        "compare.original",
    );
}

#[test]
fn cmp10_saved_units_mixed_directions_quality_and_capture_warnings_are_preserved() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    b.trial.input.audio.frames = 1_600;
    b.trial.input.audio.warnings = vec![CaptureWarning::PartialRecording];
    b.report = report(8_000, 1, 1_600, 150.0, SampleValue::Finite(-12.0));
    b.report.quality = vec![Quality {
        kind: QualityKind::ClipCandidate,
        fraction: Some(0.25),
    }];
    let before = b.clone();
    let prepared = [a.prepare(), b.prepare()];
    let frozen = prepared.clone();
    let c = compare(&prepared, request(prepared[0].cohort(), Some(&tid(2)))).unwrap();
    assert_eq!(c.points, [tid(1), tid(2)]);
    let s = c.rows[&tid(2)].trial.summary();
    assert_eq!(
        s.values,
        Some(ComparisonValues {
            f0_median_hz: SampleValue::Finite(150.0),
            f0_p10_hz: SampleValue::Finite(150.0),
            f0_p90_hz: SampleValue::Finite(150.0),
            f0_valid_fraction: SampleValue::Finite(1.0),
            rms_dbfs: SampleValue::Finite(-12.0),
            duration_seconds: 0.2,
            low_seconds: 0.0,
            low_fraction: 0.0,
        })
    );
    assert_eq!(s.quality, before.report.quality);
    assert_eq!(s.capture_warnings, [CaptureWarning::PartialRecording]);
    assert_eq!(s.original, before.trial.input.audio.original);
    assert_eq!(s.created_at, before.trial.created_at);
    assert_eq!(s.evidence, before.trial.match_evidence);
    assert_eq!(b, before);
    assert_eq!(prepared, frozen);
    // Pure repeated evaluation is deterministic and preserves all input DTOs.
    assert_eq!(
        c,
        compare(&prepared, request(prepared[0].cohort(), Some(&tid(2)))).unwrap()
    );
}

#[test]
fn cmp10_digital_silence_is_preserved_without_zero_or_finite_substitute() {
    let mut f = Fixture::new(1);
    f.report = report(8_000, 1, 800, 100.0, SampleValue::DigitalSilence);
    f.missing(MissingReason::Unvoiced, true);
    let p = f.prepare();
    assert!(p.reasons().is_empty());
    let v = p.summary().values.as_ref().unwrap();
    assert_eq!(v.rms_dbfs, SampleValue::DigitalSilence);
    assert_eq!(
        v.f0_median_hz,
        SampleValue::Missing(MissingReason::Unvoiced)
    );
    assert_eq!(v.duration_seconds, 0.1);
}

#[test]
fn cmp01_prepared_summary_outlives_borrowed_report_without_copying_full_input() {
    let prepared = {
        let f = Fixture::new(1);
        f.prepare()
    };
    assert_eq!(prepared.summary().id, tid(1));
    assert_eq!(
        prepared.summary().values.as_ref().unwrap().f0_median_hz,
        SampleValue::Finite(100.0)
    );
    assert!(prepared.cohort().is_some());
}
