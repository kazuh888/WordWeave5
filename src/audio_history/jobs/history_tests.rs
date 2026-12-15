//! Independent 5A-R/C acceptance. Synthetic local fixtures only.
//! AC01/02/04/08-12/14/16; history-stage5-design A01/A02.

mod read_cases {
    //! I7-host independent acceptance: handwritten immutable files, one fixed root,
    //! partial reads and shared comparison. No user data, analyzer or network.
    #![cfg(windows)]
    use super::super::history::history_view_at;
    use super::super::*;

    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::{
        assets::{self, AssetKind, AssetStore},
        store::{Progress, Storage},
    };
    use acoustic_analysis::{
        AnalysisProfile, AnalysisReport, AnalysisStatus, EngineIdentity, Measures, PitchMeasure,
        SampleValue, TimedValue,
    };
    use practice_history::compare::{DuplicateScope, MatchState};
    use serde::Serialize;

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
            AdviceFixture { run, result_ref }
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

    // Independent history projection cases.
    fn query(cases: &[&Case]) -> HistoryQuery {
        HistoryQuery {
            selected: cases
                .iter()
                .map(|c| (c.trial.id.clone(), Some(c.run.id.clone())))
                .collect(),
            ..Default::default()
        }
    }
    fn project(f: &Fixture, root: &RootFixture, q: &HistoryQuery) -> HistoryViewModel {
        history_view_at(
            &HistoryReader::new(&f.storage),
            Some(root.reference.clone()),
            q,
        )
        .unwrap()
    }
    fn basis(v: &HistoryViewModel, n: u64) -> ComparisonBasis {
        ComparisonBasis {
            trial: tid(n),
            run: v.selected[&tid(n)].clone().unwrap(),
            cohort: v.rows[&tid(n)].cohort.clone().unwrap(),
        }
    }
    fn date(year: i32, month: u32, day: u32) -> CalendarDate {
        CalendarDate { year, month, day }
    }

    #[test]
    fn r01_empty_single_and_middle_current_use_literal_ids() {
        let f = Fixture::new();
        let empty = history_view_at(
            &HistoryReader::new(&f.storage),
            None,
            &HistoryQuery::default(),
        )
        .unwrap();
        assert!(empty.rows.is_empty());
        assert!(empty.selection.first.is_none());
        for count in 1..=3 {
            let cases: Vec<_> = (1..=count).map(|n| f.case(n)).collect();
            let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
            let mut q = query(&cases.iter().collect::<Vec<_>>());
            let initial = project(&f, &root, &q);
            assert!(initial.selection.first.is_none());
            assert!(initial.selection.current.is_none());
            q.baseline = Some(basis(&initial, 1));
            q.current = Some(tid(count.min(2)));
            let v = project(&f, &root, &q);
            assert_eq!(v.points, (1..=count).map(tid).collect::<Vec<_>>());
            assert_eq!(v.selection.first, Some(tid(1)));
            assert_eq!(v.selection.current, Some(tid(count.min(2))));
            assert_eq!(
                v.selection.previous,
                if count == 1 { None } else { Some(tid(1)) }
            );
        }
    }

    #[test]
    fn r01_same_utc_uses_admitted_order_not_display_offset() {
        let f = Fixture::new();
        let mut a = f.case(1);
        let mut b = f.case(2);
        for (c, offset) in [(&mut a, 540), (&mut b, -300)] {
            if let PracticeClaim::Practice { performed_at, .. } = &mut c.trial.claim {
                *performed_at = RecordedAt {
                    utc_millis: 1_700_000_000_000,
                    offset_minutes: offset,
                };
            }
        }
        let root = f.root(&[&b.trial, &a.trial]);
        let v = project(&f, &root, &query(&[&a, &b]));
        assert_eq!(v.practice_order, [tid(2), tid(1)]);
    }

    #[test]
    fn r02_multiple_runs_and_explicit_none_never_fallback() {
        let f = Fixture::new();
        let mut a = f.case(1);
        let mut cancelled = a.run.clone();
        cancelled.id = rid(2);
        cancelled.state = AnalysisRunState::Cancelled;
        cancelled.result = None;
        cancelled.failure = Some(FailureCode {
            domain: FailureDomain::Analysis,
            code: "synthetic_cancelled".into(),
        });
        cancelled.validate().expect("valid cancelled fixture");
        a.trial
            .analysis
            .insert(cancelled.id.clone(), f.put(&cancelled));
        let root = f.root(&[&a.trial]);
        assert_eq!(
            project(&f, &root, &HistoryQuery::default()).selected[&tid(1)],
            None
        );
        let mut q = query(&[&a]);
        q.selected.insert(tid(1), None);
        assert_eq!(project(&f, &root, &q).selected[&tid(1)], None);
        q.selected.insert(tid(1), Some(rid(2)));
        let v = project(&f, &root, &q);
        assert_eq!(v.selected[&tid(1)], Some(rid(2)));
        assert!(v.rows[&tid(1)].summary.values.is_none());
        assert_eq!(v.rows[&tid(1)].analysis_runs.len(), 2);
    }

    #[test]
    fn r03_basis_changes_only_for_same_known_conditions() {
        for different in [false, true] {
            let f = Fixture::new();
            let mut a = f.case(1);
            let old = f.root(&[&a.trial]);
            let mut q = query(&[&a]);
            q.baseline = Some(basis(&project(&f, &old, &q), 1));
            q.current = Some(tid(1));
            a.run.id = rid(2);
            if different {
                a.report.pitch_engine.as_mut().unwrap().version = "2".into();
            }
            a.refresh(&f);
            let new = f.root(&[&a.trial]);
            q.selected.insert(tid(1), Some(rid(2)));
            let v = project(&f, &new, &q);
            if different {
                assert!(v.baseline.is_none());
                assert!(v.selection.current.is_none());
            } else {
                assert_eq!(v.baseline.unwrap().run, rid(2));
                assert_eq!(v.points, [tid(1)]);
            }
        }
    }

    #[test]
    fn r04_page_external_and_trashed_duplicate_still_count() {
        for trash in [false, true] {
            let f = Fixture::new();
            let mut cases: Vec<_> = (1..=35).map(|n| f.case(n)).collect();
            let (first, rest) = cases.split_at_mut(1);
            rest[33].duplicate_of(&f, &first[0], false);
            if trash {
                rest[33].trial.trashed_at = Some(at(100));
            }
            let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
            let mut q = query(&cases.iter().collect::<Vec<_>>());
            q.baseline = Some(basis(&project(&f, &root, &q), 1));
            let v = project(&f, &root, &q);
            assert_eq!(v.rows.len(), 35);
            assert_eq!(v.duplicate_scope, DuplicateScope::Complete);
            assert!(!v.points.contains(&tid(1)));
            assert!(!v.points.contains(&tid(35)));
            assert_eq!(v.points.len(), 33);
        }
    }

    #[test]
    fn r05_each_missing_component_retains_healthy_neighbor_and_correct_scope() {
        for part in ["head", "original", "report", "advice"] {
            let f = Fixture::new();
            let mut a = f.case(1);
            let mut b = f.case(2);
            b.report = report(200.0);
            b.refresh(&f);
            assert_ne!(
                a.report_ref, b.report_ref,
                "healthy neighbor must not share the removed Report"
            );
            assert_ne!(a.trial.input.audio.original, b.trial.input.audio.original);
            let advice = f.advice(&mut a, 10, AdviceAssessment::Assessed);
            let root = f.root(&[&a.trial, &b.trial]);
            let mut q = query(&[&a, &b]);
            q.baseline = Some(basis(&project(&f, &root, &q), 2));
            let missing = match part {
                "head" => &root.document.trials[&tid(1)].document,
                "original" => &a.trial.input.audio.original,
                "report" => &a.report_ref,
                _ => &advice.result_ref,
            };
            f.remove(missing);
            let v = project(&f, &root, &q);
            assert!(v.rows[&tid(2)].summary.values.is_some());
            if part == "head" {
                assert_eq!(v.duplicate_scope, DuplicateScope::Incomplete);
                assert!(v.points.is_empty());
                assert_eq!(v.unavailable_trial_count, 1);
            } else {
                assert_eq!(v.duplicate_scope, DuplicateScope::Complete);
                assert_eq!(v.rows[&tid(1)].summary.values.is_some(), part != "report");
                if part == "original" {
                    assert!(!v.rows[&tid(1)].original_available);
                }
                assert_eq!(v.selected[&tid(1)], Some(rid(1)));
            }
        }
    }

    #[test]
    fn r05_missing_shared_report_makes_both_referencing_trials_unavailable() {
        let f = Fixture::new();
        let a = f.case(1);
        let b = f.case(2);
        assert_eq!(
            a.report_ref, b.report_ref,
            "fixture intentionally shares one Report"
        );
        let root = f.root(&[&a.trial, &b.trial]);
        let q = query(&[&a, &b]);
        f.remove(&a.report_ref);
        let v = project(&f, &root, &q);
        assert_eq!(v.rows.len(), 2);
        assert_eq!(v.duplicate_scope, DuplicateScope::Complete);
        for id in [tid(1), tid(2)] {
            assert!(v.rows[&id].summary.values.is_none());
            assert_eq!(v.selected[&id], Some(rid(1)));
            assert!(v.diagnostics.iter().any(|d| d.trial.as_ref() == Some(&id)));
        }
    }

    #[test]
    fn r06_individual_cap_does_not_hide_neighbor_or_exhaust_session() {
        let f = Fixture::new();
        let mut a = f.case(1);
        let b = f.case(2);
        a.replace_result(&f, f.padded(&a.report, 2 * MIB + 1));
        let root = f.root(&[&a.trial, &b.trial]);
        let reader = HistoryReader::with_limits(
            &f.storage,
            HistoryLimits {
                max_nodes: 100,
                max_total_bytes: 16 * MIB as u64,
            },
        )
        .unwrap();
        let v = history_view_at(&reader, Some(root.reference), &query(&[&a, &b])).unwrap();
        assert!(!v.session_budget_exhausted);
        assert_eq!(v.duplicate_scope, DuplicateScope::Complete);
        assert!(v.rows[&tid(1)].summary.values.is_none());
        assert!(v.rows[&tid(2)].summary.values.is_some());
    }

    #[test]
    fn r06_cumulative_nodes_and_bytes_keep_completed_first_trial_only() {
        for nodes in [true, false] {
            let f = Fixture::new();
            let a = f.case(1);
            let b = f.case(2);
            let root = f.root(&[&a.trial, &b.trial]);
            let refs = [
                root.reference.as_blob(),
                &a.report_ref,
                &a.run_ref,
                &a.trial.input.audio.original,
                &root.document.trials[&tid(1)].document,
            ];
            let bytes: u64 = refs.iter().map(|r| r.bytes).sum();
            let reader = HistoryReader::with_limits(
                &f.storage,
                HistoryLimits {
                    max_nodes: if nodes { 5 } else { 100 },
                    max_total_bytes: if nodes { 16 * MIB as u64 } else { bytes },
                },
            )
            .unwrap();
            let v = history_view_at(&reader, Some(root.reference), &query(&[&a, &b])).unwrap();
            assert!(v.session_budget_exhausted);
            assert_eq!(v.duplicate_scope, DuplicateScope::Incomplete);
            assert_eq!(v.rows.keys().cloned().collect::<Vec<_>>(), [tid(1)]);
            assert!(v.rows[&tid(1)].summary.values.is_some());
            assert!(v.points.is_empty());
            assert_eq!(v.unavailable_trial_count, 1);
        }
    }

    #[test]
    fn r07_period_is_half_open_and_never_replaces_global_selection() {
        let f = Fixture::new();
        let mut cases: Vec<_> = (1..=4).map(|n| f.case(n)).collect();
        for (c, millis) in
            cases
                .iter_mut()
                .zip([1797346799999, 1797346800000, 1797433199999, 1797433200000])
        {
            if let PracticeClaim::Practice { performed_at, .. } = &mut c.trial.claim {
                *performed_at = RecordedAt {
                    utc_millis: millis,
                    offset_minutes: -300,
                };
            }
        }
        let root = f.root(&cases.iter().map(|c| &c.trial).collect::<Vec<_>>());
        let mut q = query(&cases.iter().collect::<Vec<_>>());
        q.baseline = Some(basis(&project(&f, &root, &q), 1));
        q.current = Some(tid(4));
        let all = project(&f, &root, &q);
        q.period =
            Some(HistoryPeriod::from_dates(date(2026, 12, 16), date(2026, 12, 16), 540).unwrap());
        assert_eq!(
            q.period.unwrap().utc_bounds(),
            (1797346800000, 1797433200000)
        );
        let v = project(&f, &root, &q);
        assert_eq!(v.visible_points, [tid(2), tid(3)]);
        assert_eq!(v.points, all.points);
        assert_eq!(v.selection, all.selection);
        assert_eq!(v.excluded_count, all.excluded_count);
        assert_eq!(v.outside_period.first, Some(tid(1)));
        assert_eq!(v.outside_period.current, Some(tid(4)));
        assert_eq!(v.totals.points, 4);
    }

    #[test]
    fn r08_invalid_dates_time_offsets_and_bounds_are_rejected() {
        assert!(HistoryPeriod::from_dates(date(2024, 2, 29), date(2024, 2, 29), 0).is_ok());
        for invalid in [
            date(2026, 2, 29),
            date(0, 1, 1),
            date(10000, 1, 1),
            date(2026, 13, 1),
        ] {
            assert!(HistoryPeriod::from_dates(invalid, invalid, 0).is_err());
        }
        assert!(HistoryPeriod::from_dates(date(2026, 12, 17), date(2026, 12, 16), 0).is_err());
        for offset in [-1440, 1440] {
            assert!(practice_recorded_at(date(2026, 12, 16), 0, 0, 0, offset).is_err());
        }
        for (h, m, s) in [(24, 0, 0), (0, 60, 0), (0, 0, 60)] {
            assert!(practice_recorded_at(date(2026, 12, 16), h, m, s, 0).is_err());
        }
        assert_eq!(
            practice_recorded_at(date(2026, 12, 16), 0, 0, 0, 540)
                .unwrap()
                .utc_millis,
            1797346800000
        );
    }

    #[test]
    fn r09_fixed_root_projection_does_not_resolve_current_progress() {
        let f = Fixture::new();
        let a = f.case(1);
        let b = f.case(2);
        let old = f.root(&[&a.trial]);
        let new = f.root(&[&b.trial]);
        let mut p = Progress::default();
        p.audio_history = Some(new.reference);
        let bytes = serde_json::to_vec(&p).unwrap();
        fs::write(f.storage.dir.join("progress.json"), &bytes).unwrap();
        let v = project(&f, &old, &query(&[&a]));
        assert_eq!(v.root, Some(old.reference));
        assert_eq!(v.rows.keys().cloned().collect::<Vec<_>>(), [tid(1)]);
        assert_eq!(
            fs::read(f.storage.dir.join("progress.json")).unwrap(),
            bytes
        );
    }

    #[test]
    fn r10_detail_retains_fixed_text_when_original_and_selected_report_are_missing() {
        let f = Fixture::new();
        let a = f.case(1);
        let root = f.root(&[&a.trial]);
        let mut p = Progress::default();
        p.audio_history = Some(root.reference.clone());
        fs::write(
            f.storage.dir.join("progress.json"),
            serde_json::to_vec(&p).unwrap(),
        )
        .unwrap();
        f.remove(&a.trial.input.audio.original);
        f.remove(&a.report_ref);
        let key = DetailKey {
            root: root.reference,
            target: TrialTarget {
                id: tid(1),
                expected: root.document.trials[&tid(1)].document.clone(),
            },
            analysis: Some(rid(1)),
            advice: None,
            reflection: None,
        };
        let d = HistoryWorker::for_store(&f.storage)
            .unwrap()
            .history_detail(&key)
            .unwrap();
        assert_eq!(d.trial.input.reference.text, "Synthetic sentence.");
        assert!(d.original.is_err());
        assert!(d.analysis.unwrap().is_err());
        assert!(d.advice.is_none());
    }

    #[test]
    fn c04_ai_conflict_and_unavailable_evidence_do_not_erase_human_source() {
        for assessment in [
            AdviceAssessment::ReferenceMismatch,
            AdviceAssessment::Unassessable,
        ] {
            let f = Fixture::new();
            let mut a = f.case(1);
            let evidence = f.advice(&mut a, 10, assessment);
            let positive = f.advice(&mut a, 11, AdviceAssessment::Assessed);
            let root = f.root(&[&a.trial]);
            let mut q = query(&[&a]);
            let healthy = project(&f, &root, &q);
            assert_eq!(
                healthy.rows[&tid(1)].summary.evidence,
                a.trial.match_evidence
            );
            if assessment == AdviceAssessment::ReferenceMismatch {
                assert_eq!(
                    healthy.rows[&tid(1)].summary.match_state,
                    MatchState::Conflict
                );
            }
            f.remove(&evidence.result_ref);
            let damaged = project(&f, &root, &q);
            assert_eq!(
                damaged.rows[&tid(1)].summary.evidence,
                a.trial.match_evidence
            );
            assert_eq!(
                damaged.rows[&tid(1)].summary.unavailable_evidence,
                [rid(10)]
            );
            assert!(damaged.rows[&tid(1)].summary.values.is_some());
            assert!(!damaged.rows[&tid(1)].advice_runs.is_empty());
            // The positive later result remains readable; it cannot erase mismatch.
            assert!(HistoryReader::new(&f.storage)
                .read_advice(&a.trial, &positive.run.id)
                .is_ok());
            q.current = Some(tid(1));
            assert!(project(&f, &root, &q).selection.current.is_none());
        }
    }

    #[test]
    fn r07_reference_uses_creation_time_and_empty_period_keeps_roles() {
        let f = Fixture::new();
        let mut a = f.case(1);
        let mut b = f.case(2);
        a.trial.claim = PracticeClaim::Reference;
        a.trial.created_at = RecordedAt {
            utc_millis: 1797346800000,
            offset_minutes: -300,
        };
        if let PracticeClaim::Practice { performed_at, .. } = &mut b.trial.claim {
            *performed_at = RecordedAt {
                utc_millis: 1797346800000,
                offset_minutes: 0,
            };
        }
        b.trial.created_at = RecordedAt {
            utc_millis: 1797433200000,
            offset_minutes: 540,
        };
        let root = f.root(&[&a.trial, &b.trial]);
        let mut q = query(&[&a, &b]);
        q.baseline = Some(basis(&project(&f, &root, &q), 2));
        q.current = Some(tid(2));
        q.period =
            Some(HistoryPeriod::from_dates(date(2026, 12, 16), date(2026, 12, 16), 540).unwrap());
        let v = project(&f, &root, &q);
        assert_eq!(v.visible_reference, [tid(1)]);
        assert_eq!(v.visible_practice, [tid(2)]);
        q.period =
            Some(HistoryPeriod::from_dates(date(2026, 12, 18), date(2026, 12, 18), 540).unwrap());
        let empty = project(&f, &root, &q);
        assert!(empty.visible_reference.is_empty());
        assert!(empty.visible_practice.is_empty());
        assert_eq!(empty.selection, v.selection);
        assert_eq!(empty.totals, v.totals);
    }

    #[test]
    fn c04_real_writer_adds_human_evidence_beside_ai_then_refuses_damaged_root() {
        let f = Fixture::new();
        let mut a = f.case(1);
        let wav = super::confirm_cases::synthetic_wav(9000);
        a.trial.input.audio.original = f.put_bytes(&wav);
        a.run.audio = digest(&wav);
        a.trial.match_evidence.clear();
        a.refresh(&f);
        let ai = f.advice(&mut a, 10, AdviceAssessment::ReferenceMismatch);
        let root = f.root(&[&a.trial]);
        let mut p = Progress::default();
        p.audio_history = Some(root.reference);
        fs::write(
            f.storage.dir.join("progress.json"),
            serde_json::to_vec(&p).unwrap(),
        )
        .unwrap();
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let saved = worker
            .load_saved(&tid(1))
            .expect("healthy closure fixture before operation");
        let h = HeardOriginalTarget {
            root: saved.root().clone(),
            target: saved.target().clone(),
            original: saved.trial().input.audio.original.clone(),
            reference: saved.reference_hash().clone(),
        };
        let attempt = worker.match_attempt(&saved, &h, at(20)).unwrap();
        let healthy = match worker
            .persist(&attempt, &std::sync::atomic::AtomicBool::new(false))
            .outcome
        {
            PersistOutcome::Committed(s) => s,
            _ => panic!("healthy confirmation must commit"),
        };
        assert_eq!(healthy.trial().match_evidence.len(), 2);
        let mut q = query(&[&a]);
        let v = worker.history_view(&q).unwrap();
        assert_eq!(v.rows[&tid(1)].summary.match_state, MatchState::Conflict);
        f.remove(&ai.result_ref);
        let damaged = worker.history_view(&q).unwrap();
        assert_eq!(
            damaged.rows[&tid(1)].summary.evidence,
            healthy.trial().match_evidence
        );
        assert_eq!(
            damaged.rows[&tid(1)].summary.unavailable_evidence,
            [rid(10)]
        );
        let current_h = HeardOriginalTarget {
            root: healthy.root().clone(),
            target: healthy.target().clone(),
            original: healthy.trial().input.audio.original.clone(),
            reference: healthy.reference_hash().clone(),
        };
        assert!(worker.match_attempt(&healthy, &current_h, at(21)).is_err());
        q.current = Some(tid(1));
        assert!(worker.history_view(&q).unwrap().selection.current.is_none());
    }

    #[test]
    fn r03_unknown_decoder_identity_clears_basis_and_current_without_fallback() {
        let f = Fixture::new();
        let mut a = f.case(1);
        let root = f.root(&[&a.trial]);
        let mut q = query(&[&a]);
        q.baseline = Some(basis(&project(&f, &root, &q), 1));
        q.current = Some(tid(1));
        assert_eq!(project(&f, &root, &q).points, [tid(1)]);
        // Valid saved analysis with unknown identity; not a malformed Report.
        a.run.id = rid(2);
        a.run.decoder.binary_sha256 = None;
        a.refresh(&f);
        a.run.validate().expect("valid unknown decoder fixture");
        let changed = f.root(&[&a.trial]);
        q.selected.insert(tid(1), Some(rid(2)));
        let v = project(&f, &changed, &q);
        assert_eq!(v.selected[&tid(1)], Some(rid(2)));
        assert!(v.rows[&tid(1)].cohort.is_none());
        assert!(
            v.rows[&tid(1)].summary.values.is_some(),
            "unknown identity does not erase finite values"
        );
        assert!(v.baseline.is_none());
        assert_eq!(v.baseline_issue, Some(BaselineIssue::UnknownConditions));
        assert!(v.selection.first.is_none());
        assert!(v.selection.previous.is_none());
        assert!(v.selection.current.is_none());
        assert!(v.points.is_empty());
        assert_eq!(v.rows[&tid(1)].analysis_runs.len(), 2);
    }

    fn read_ledger(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                assert!(!kind.is_symlink(), "isolated fixture contains a link");
                if kind.is_dir() {
                    walk(root, &entry.path(), out);
                } else if entry.file_name() != "app.lock" {
                    out.insert(
                        entry.path().strip_prefix(root).unwrap().into(),
                        fs::read(entry.path()).unwrap(),
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn r09_all_persisted_bytes_preserved_by_normal_partial_and_budgeted_reads() {
        for mode in [
            "normal",
            "original_missing",
            "report_missing",
            "head_missing",
            "budget",
        ] {
            let f = Fixture::new();
            let a = f.case(1);
            let b = f.case(2);
            let root = f.root(&[&a.trial, &b.trial]);
            let q = query(&[&a, &b]);
            let mut p = Progress::default();
            p.audio_history = Some(root.reference.clone());
            p.japanese_drafts
                .insert("preserve".into(), "合成教材・inkの代用内容".into());
            p.study_seconds.insert("2026-12-16".into(), 37);
            fs::write(
                f.storage.dir.join("progress.json"),
                serde_json::to_vec(&p).unwrap(),
            )
            .unwrap();
            fs::create_dir(f.temp.0.join("neighbor")).unwrap();
            fs::write(
                f.temp.0.join("neighbor/ink-sentinel"),
                b"synthetic unrelated bytes",
            )
            .unwrap();
            match mode {
                "original_missing" => f.remove(&a.trial.input.audio.original),
                "report_missing" => f.remove(&a.report_ref),
                "head_missing" => f.remove(&root.document.trials[&tid(1)].document),
                _ => {}
            }
            let worker = HistoryWorker::for_store(&f.storage).unwrap();
            let before = read_ledger(&f.temp.0);
            let v = if mode == "budget" {
                let reader = HistoryReader::with_limits(
                    &f.storage,
                    HistoryLimits {
                        max_nodes: 5,
                        max_total_bytes: 16 * MIB as u64,
                    },
                )
                .unwrap();
                history_view_at(&reader, Some(root.reference.clone()), &q).unwrap()
            } else {
                worker.history_view(&q).unwrap()
            };
            assert_eq!(
                read_ledger(&f.temp.0),
                before,
                "view modified persisted bytes: {mode}"
            );
            assert_eq!(v.root, Some(root.reference.clone()));
            let key = DetailKey {
                root: root.reference,
                target: TrialTarget {
                    id: tid(1),
                    expected: root.document.trials[&tid(1)].document.clone(),
                },
                analysis: Some(rid(1)),
                advice: None,
                reflection: None,
            };
            let d = worker.history_detail(&key);
            assert_eq!(d.is_err(), mode == "head_missing");
            assert_eq!(
                read_ledger(&f.temp.0),
                before,
                "detail modified persisted bytes: {mode}"
            );
        }
    }
}

mod confirm_cases {
    //! Independent confirmation fixture registered for 5A-R/C.
    //! Local synthetic data; no network or device access.
    use super::super::*;
    use crate::store::{Progress, ProgressHistoryHead, Storage};
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
    };

    static NEXT_HISTORY_FIXTURE: AtomicU64 = AtomicU64::new(0);
    const FIXED_TEXT: &str = "Keep this exact text.\n教材編集後も固定する。";
    const CAPTURE_BYTES: &[u8] = br#"{"device":"synthetic microphone","distance":"20 cm","gain":"fixed gain","environment":"synthetic room"}"#;

    // Literal oracle: 2026-12-16 local date at +09:00, inclusive start/exclusive end.
    // Never derive these expectations using the production date conversion.
    const DAY_START_UTC_MS: i64 = 1_797_346_800_000;
    const DAY_END_UTC_MS: i64 = 1_797_433_200_000;

    fn fixture_hash(bytes: &[u8]) -> Sha256 {
        Sha256::parse(&crate::assets::sha256(bytes).expect("synthetic digest")).unwrap()
    }

    fn fixed_at(utc_millis: i64, offset_minutes: i16) -> RecordedAt {
        RecordedAt {
            utc_millis,
            offset_minutes,
        }
    }

    // Exactly 800 mono PCM16 frames at 8 kHz; compatible with the handwritten
    // I7 0.1-second Report. Sample variation makes different immutable originals.
    pub(super) fn synthetic_wav(sample: i16) -> Vec<u8> {
        let data_bytes = 1_600u32;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data_bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(8_000u32.to_le_bytes());
        wav.extend(16_000u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_bytes.to_le_bytes());
        for _ in 0..800 {
            wav.extend(sample.to_le_bytes());
        }
        assert_eq!(wav.len(), 1_644, "fixture header/frame mismatch");
        wav
    }

    struct HistoryFixture {
        storage: Storage,
        owned_root: PathBuf,
        _cleanup: CleanupRoot,
    }

    struct CleanupRoot(PathBuf);
    impl Drop for CleanupRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl HistoryFixture {
        fn new() -> Self {
            let tick = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let owned_root = std::env::temp_dir().join(format!(
                "ww5-i8-author-{}-{tick}-{}",
                std::process::id(),
                NEXT_HISTORY_FIXTURE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&owned_root).expect("new isolated synthetic root");
            let storage = Storage::at(owned_root.join("host")).unwrap();
            let mut progress = Progress::default();
            progress
                .japanese_drafts
                .insert("preserve".into(), "合成の既存下書き".into());
            progress.study_seconds.insert("2026-12-15".into(), 31);
            storage.save_progress(&progress).unwrap();
            Self {
                storage,
                _cleanup: CleanupRoot(owned_root.clone()),
                owned_root,
            }
        }

        fn draft(&self, sample: i16, claim: PracticeClaim) -> SaveDraft {
            SaveDraft::new(
                qwen_audio::AudioInput::parse(synthetic_wav(sample)).unwrap(),
                DraftMetadata {
                    source: SourceTag {
                        host: "wordweave5".into(),
                        id: "synthetic-history-only".into(),
                        version: fixture_hash(b"fixed-material-v1").as_str().into(),
                    },
                    reference: FIXED_TEXT.into(),
                    origin: Origin::Imported,
                    warnings: vec![],
                    capture: CaptureProfile {
                        device: Some("synthetic microphone".into()),
                        distance: Some("20 cm".into()),
                        gain: Some("fixed gain".into()),
                        environment: Some("synthetic room".into()),
                        confirmed_at: Some(fixed_at(DAY_START_UTC_MS, 540)),
                        version: fixture_hash(CAPTURE_BYTES),
                    },
                    claim,
                },
            )
            .expect("valid independent WAV/metadata fixture")
        }

        fn save_reference(&self, sample: i16) -> SavedTrial {
            let mut worker = HistoryWorker::for_store(&self.storage).unwrap();
            let attempt = worker
                .freeze(self.draft(sample, PracticeClaim::Reference))
                .unwrap();
            let report = worker.persist(&attempt, &AtomicBool::new(false));
            assert!(!report.cleanup_warning, "fixture cleanup failure");
            let saved = match report.outcome {
                PersistOutcome::Committed(saved) => saved,
                _ => panic!("fixture did not reach verified real commit"),
            };
            assert_eq!(saved.audio_hash(), &fixture_hash(&synthetic_wav(sample)));
            assert_eq!(saved.reference_hash(), &fixture_hash(FIXED_TEXT.as_bytes()));
            assert_eq!(&saved.trial().claim, &PracticeClaim::Reference);
            let read = HistoryWorker::for_store(&self.storage)
                .unwrap()
                .load_saved(saved.trial_id())
                .unwrap();
            assert_eq!(read.trial(), saved.trial(), "fixture reopen mismatch");
            saved
        }

        fn current_root(&self) -> Option<RootRef> {
            ProgressHistoryHead.read_current(&self.storage).unwrap()
        }

        // Capture after opening any reader/worker, so lock-file initialization is
        // not misclassified as a history mutation. Use for pure-read preservation.
        fn history_files(&self) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
            fn visit(
                root: &std::path::Path,
                dir: &std::path::Path,
                out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
            ) {
                if !dir.exists() {
                    return;
                }
                for entry in fs::read_dir(dir).unwrap() {
                    let entry = entry.unwrap();
                    let ty = entry.file_type().unwrap();
                    assert!(!ty.is_symlink(), "fixture must contain no links");
                    if ty.is_dir() {
                        visit(root, &entry.path(), out);
                    } else if ty.is_file() {
                        out.insert(
                            entry.path().strip_prefix(root).unwrap().to_path_buf(),
                            fs::read(entry.path()).unwrap(),
                        );
                    }
                }
            }
            let mut files = std::collections::BTreeMap::new();
            visit(
                &self.storage.dir,
                &self.storage.dir.join("audio-history"),
                &mut files,
            );
            files
        }
    }

    // R01–R10/C01–C06 use the agreed query DTO below.
    // Preserve literal expected IDs/order/value sets from the contract; do not
    // generate expected values by calling history_view/load_comparison/compare.
    // Fixture validation passing is not a RED or acceptance result.
    // Independent confirmation persistence cases.
    fn committed(report: PersistReport) -> SavedTrial {
        assert!(!report.cleanup_warning);
        match report.outcome {
            PersistOutcome::Committed(s) => s,
            _ => panic!("expected verified commit"),
        }
    }
    fn heard(s: &SavedTrial) -> HeardOriginalTarget {
        HeardOriginalTarget {
            root: s.root().clone(),
            target: s.target().clone(),
            original: s.trial().input.audio.original.clone(),
            reference: s.reference_hash().clone(),
        }
    }
    fn time() -> RecordedAt {
        fixed_at(DAY_START_UTC_MS, 540)
    }

    #[test]
    fn c01_both_confirmations_required_and_existing_practice_immutable() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(1234);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let before = f.current_root();
        for (speaker, timestamp) in [(None, None), (Some(time()), None), (None, Some(time()))] {
            assert!(worker
                .practice_attempt(&saved, time(), speaker, timestamp)
                .is_err());
            assert_eq!(f.current_root(), before);
        }
        let attempt = worker
            .practice_attempt(&saved, time(), Some(time()), Some(time()))
            .unwrap();
        let result = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(result.trial_id(), saved.trial_id());
        assert_eq!(result.trial().input, saved.trial().input);
        assert_eq!(
            result.trial().claim,
            PracticeClaim::Practice {
                performed_at: time(),
                self_speaker_confirmed_at: time(),
                time_confirmed_at: time(),
                duplicate_confirmed: false
            }
        );
        assert!(worker
            .practice_attempt(
                &result,
                fixed_at(DAY_END_UTC_MS, 540),
                Some(time()),
                Some(time())
            )
            .is_err());
        let id = result.trial_id().clone();
        let expected = result.trial().clone();
        drop(worker);
        drop(result);
        drop(saved);
        // Release real Storage lock before reopening; fixture guard remains alive.
        drop(f.storage);
        let reopened = Storage::at(f.owned_root.join("host")).unwrap();
        assert_eq!(
            HistoryWorker::for_store(&reopened)
                .unwrap()
                .load_saved(&id)
                .unwrap()
                .trial(),
            &expected
        );
        let p = reopened.read_progress().unwrap();
        assert_eq!(p.study_seconds["2026-12-15"], 31);
        assert_eq!(p.japanese_drafts["preserve"], "合成の既存下書き");
    }

    fn duplicate_reference(f: &HistoryFixture, sample: i16) -> SavedTrial {
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let attempt = worker
            .freeze(f.draft(sample, PracticeClaim::Reference))
            .unwrap();
        let prompt = match worker.persist(&attempt, &AtomicBool::new(false)).outcome {
            PersistOutcome::NeedsDuplicateConfirmation(p) => p,
            _ => panic!("fixture duplicate prompt"),
        };
        let accepted = worker.confirm_duplicate(&attempt, &prompt, time()).unwrap();
        committed(worker.persist(&accepted, &AtomicBool::new(false)))
    }

    #[test]
    fn c02_practice_duplicate_lists_all_other_trials_and_requires_fresh_approval() {
        let f = HistoryFixture::new();
        let first = f.save_reference(4000);
        let second = duplicate_reference(&f, 4000);
        let third = duplicate_reference(&f, 4000);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let current = worker.load_saved(first.trial_id()).unwrap();
        let attempt = worker
            .practice_attempt(&current, time(), Some(time()), Some(time()))
            .unwrap();
        let before = f.current_root();
        let prompt = match worker.persist(&attempt, &AtomicBool::new(false)).outcome {
            PersistOutcome::NeedsDuplicateConfirmation(p) => p,
            _ => panic!("ConfirmPractice must request duplicates"),
        };
        let mut expected = vec![second.trial_id().clone(), third.trial_id().clone()];
        expected.sort();
        assert_eq!(prompt.matches(), expected);
        assert_eq!(f.current_root(), before);
        let confirmed = worker.confirm_duplicate(&attempt, &prompt, time()).unwrap();
        assert_ne!(confirmed.operation(), attempt.operation());
        let result = committed(worker.persist(&confirmed, &AtomicBool::new(false)));
        assert!(matches!(
            result.trial().claim,
            PracticeClaim::Practice {
                duplicate_confirmed: true,
                ..
            }
        ));
        assert!(worker.confirm_duplicate(&attempt, &prompt, time()).is_err());
        let retry = committed(worker.persist(&confirmed, &AtomicBool::new(false)));
        assert_eq!(retry.trial(), result.trial());
    }

    #[test]
    fn c02_changed_candidate_set_rejects_old_prompt_without_publishing() {
        let f = HistoryFixture::new();
        let first = f.save_reference(4100);
        duplicate_reference(&f, 4100);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let current = worker.load_saved(first.trial_id()).unwrap();
        let attempt = worker
            .practice_attempt(&current, time(), Some(time()), Some(time()))
            .unwrap();
        let prompt = match worker.persist(&attempt, &AtomicBool::new(false)).outcome {
            PersistOutcome::NeedsDuplicateConfirmation(p) => p,
            _ => panic!("missing prompt"),
        };
        duplicate_reference(&f, 4100);
        let before = f.current_root();
        assert!(worker.confirm_duplicate(&attempt, &prompt, time()).is_err());
        assert_eq!(f.current_root(), before);
        assert_eq!(
            worker.load_saved(first.trial_id()).unwrap().trial().claim,
            PracticeClaim::Reference
        );
    }

    #[test]
    fn c03_target_mismatch_rejected_and_matching_confirmation_is_separate() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(5000);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        assert!(saved.trial().match_evidence.is_empty());
        for mutation in 0..4 {
            let mut h = heard(&saved);
            match mutation {
                0 => h.original.sha256 = fixture_hash(b"other original"),
                1 => h.reference = fixture_hash(b"edited material"),
                2 => h.target.expected.sha256 = fixture_hash(b"old head"),
                _ => h.target.id = TrialId::parse("99999999-9999-4999-8999-999999999999").unwrap(),
            }
            assert!(worker.match_attempt(&saved, &h, time()).is_err());
        }
        assert_eq!(
            worker
                .load_saved(saved.trial_id())
                .unwrap()
                .trial()
                .match_evidence
                .len(),
            0
        );
        let attempt = worker
            .match_attempt(&saved, &heard(&saved), time())
            .unwrap();
        let result = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(
            result.trial().match_evidence,
            vec![MatchEvidence::HumanConfirmed {
                at: time(),
                audio: saved.audio_hash().clone(),
                reference: saved.reference_hash().clone()
            }]
        );
        assert_eq!(result.trial().claim, PracticeClaim::Reference);
        assert_eq!(result.trial().input, saved.trial().input);
    }

    #[test]
    fn c04_healthy_human_confirmation_survives_corruption_but_new_write_is_rejected() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(6000);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let attempt = worker
            .match_attempt(&saved, &heard(&saved), time())
            .unwrap();
        let healthy = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        let path = f
            .storage
            .dir
            .join("audio-history/assets")
            .join(format!("{}.bin", healthy.audio_hash().as_str()));
        assert!(path.starts_with(&f.owned_root));
        fs::write(path, b"corrupt synthetic original").unwrap();
        let key = DetailKey {
            root: healthy.root().clone(),
            target: healthy.target().clone(),
            analysis: None,
            advice: None,
            reflection: None,
        };
        let detail = worker.history_detail(&key).unwrap();
        assert!(detail.original.is_err());
        assert_eq!(detail.trial.match_evidence, healthy.trial().match_evidence);
        assert_eq!(detail.trial.input.reference.text, FIXED_TEXT);
        let before = f.current_root();
        assert!(worker
            .match_attempt(&healthy, &heard(&healthy), time())
            .is_err());
        assert!(worker
            .practice_attempt(&healthy, time(), Some(time()), Some(time()))
            .is_err());
        assert_eq!(f.current_root(), before);
    }

    #[test]
    fn c05_commit_and_readback_faults_retry_same_operation_exactly_once() {
        use super::super::jobs_tests::{history_author_fault, HistoryAuthorFault};
        for fault in [
            HistoryAuthorFault::BeforePointer,
            HistoryAuthorFault::AfterPointer,
            HistoryAuthorFault::BeforeReadback,
            HistoryAuthorFault::AfterReadback,
        ] {
            let f = HistoryFixture::new();
            let saved = f.save_reference(7000);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let attempt = worker
                .match_attempt(&saved, &heard(&saved), time())
                .unwrap();
            let operation = attempt.operation().clone();
            let hash = attempt.request_hash().clone();
            let report =
                history_author_fault(fault, || worker.persist(&attempt, &AtomicBool::new(false)));
            // Pointer publication may succeed despite its trailing fault. Only a
            // verified claim/evidence readback permits success (AC04), never the
            // mere presence of an injected error. Readback faults must not succeed.
            if matches!(
                fault,
                HistoryAuthorFault::BeforeReadback | HistoryAuthorFault::AfterReadback
            ) {
                assert!(matches!(report.outcome, PersistOutcome::Unconfirmed(_)));
            }
            if matches!(fault, HistoryAuthorFault::BeforePointer) {
                assert!(!matches!(report.outcome, PersistOutcome::Committed(_)));
            }
            if let PersistOutcome::Committed(ref verified) = report.outcome {
                assert_eq!(verified.trial().match_evidence.len(), 1);
            }
            assert_eq!(attempt.operation(), &operation);
            assert_eq!(attempt.request_hash(), &hash);
            let result = committed(worker.persist(&attempt, &AtomicBool::new(false)));
            assert_eq!(result.trial().match_evidence.len(), 1);
            assert_eq!(result.trial().input, saved.trial().input);
            assert_eq!(
                committed(worker.persist(&attempt, &AtomicBool::new(false))).trial(),
                result.trial()
            );
        }
    }

    #[test]
    fn c06_cancelled_confirmation_preserves_original_and_can_retry_saved_attempt() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(8000);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let attempt = worker
            .practice_attempt(&saved, time(), Some(time()), Some(time()))
            .unwrap();
        let before = f.current_root();
        assert!(matches!(
            worker.persist(&attempt, &AtomicBool::new(true)).outcome,
            PersistOutcome::CancelledBeforeCommit
        ));
        assert_eq!(f.current_root(), before);
        assert_eq!(
            worker.load_saved(saved.trial_id()).unwrap().trial(),
            saved.trial()
        );
        let result = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        assert_eq!(result.trial().input, saved.trial().input);
    }

    #[test]
    fn c06_root_replacement_invalidates_old_confirmation_target() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(8100);
        let worker = HistoryWorker::for_store(&f.storage).unwrap();
        let old = heard(&saved);
        let unrelated = f.save_reference(8200);
        let before = f.current_root();
        assert_ne!(unrelated.root(), saved.root());
        assert!(worker.match_attempt(&saved, &old, time()).is_err());
        assert!(worker
            .practice_attempt(&saved, time(), Some(time()), Some(time()))
            .is_err());
        assert_eq!(f.current_root(), before);
    }

    #[test]
    fn c06_real_progress_writer_and_quota_block_confirmation_without_loss() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(8300);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let attempt = worker
            .match_attempt(&saved, &heard(&saved), time())
            .unwrap();
        let before = f.current_root();
        {
            let _gate = crate::store::acquire_progress_write().unwrap();
            assert!(!matches!(
                worker.persist(&attempt, &AtomicBool::new(false)).outcome,
                PersistOutcome::Committed(_)
            ));
        }
        assert_eq!(f.current_root(), before);
        let held_bytes = worker.quota().unwrap().retained_bytes;
        let rejected = super::super::jobs_tests::history_author_quota(held_bytes, || {
            worker.persist(&attempt, &AtomicBool::new(false))
        });
        assert!(!matches!(rejected.outcome, PersistOutcome::Committed(_)));
        assert_eq!(f.current_root(), before);
        assert_eq!(
            worker.load_saved(saved.trial_id()).unwrap().trial(),
            saved.trial()
        );
    }

    fn running_confirmation_fixture(saved: &SavedTrial) -> AnalysisRun {
        AnalysisRun {
            schema_version: 1,
            id: RunId::parse("11111111-1111-4111-8111-000000000006").unwrap(),
            trial: saved.trial_id().clone(),
            audio: saved.audio_hash().clone(),
            pcm: fixture_hash(&vec![0u8; 1600]),
            decoder: DecoderIdentity {
                name: "synthetic-pcm".into(),
                version: "1".into(),
                binary_sha256: None,
            },
            profile: acoustic_analysis::AnalysisProfile::v1(),
            state: AnalysisRunState::Running,
            started_at: time(),
            ended_at: None,
            result: None,
            failure: None,
        }
    }

    #[test]
    fn c06_unresolved_running_run_rejects_confirmations_without_replacing_head_or_run() {
        let f = HistoryFixture::new();
        let saved = f.save_reference(8400);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let run = running_confirmation_fixture(&saved);
        run.validate().unwrap();
        let attempt = worker
            .freeze_mutation(
                HistoryMutation::AddAnalysisRun {
                    target: saved.target().clone(),
                    run: run.clone(),
                },
                vec![],
            )
            .unwrap();
        let current = committed(worker.persist(&attempt, &AtomicBool::new(false)));
        let reader = HistoryReader::new(&f.storage);
        assert_eq!(
            reader.read_analysis(current.trial(), &run.id).unwrap().run,
            run,
            "fixture must durably contain Running"
        );
        let before = f.current_root();
        let files = f.history_files();
        assert!(worker
            .practice_attempt(&current, time(), Some(time()), Some(time()))
            .is_err());
        assert!(worker
            .match_attempt(&current, &heard(&current), time())
            .is_err());
        assert_eq!(f.current_root(), before);
        assert_eq!(f.history_files(), files);
        let reread = worker.load_saved(current.trial_id()).unwrap();
        assert_eq!(reread.trial(), current.trial());
        assert_eq!(
            reader.read_analysis(reread.trial(), &run.id).unwrap().run,
            run
        );
        assert_eq!(reread.trial().input, saved.trial().input);
    }

    #[test]
    fn c06_uncommitted_other_operation_is_not_silently_superseded_by_confirmation() {
        for published in [false, true] {
            let mut f = HistoryFixture::new();
            let saved = f.save_reference(8500);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let operation = OperationId::parse("22222222-2222-4222-8222-000000000006").unwrap();
            let request = FrozenHistoryRequest::new(
                HistoryMutation::AddMatchEvidence {
                    target: saved.target().clone(),
                    evidence: MatchEvidence::HumanConfirmed {
                        at: time(),
                        audio: saved.audio_hash().clone(),
                        reference: saved.reference_hash().clone(),
                    },
                },
                vec![],
            )
            .unwrap();
            // Real intent and optional publication, deliberately no progress commit.
            {
                let mut writer =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                let prepared = match writer
                    .prepare(operation.clone(), Some(saved.root()), &request)
                    .unwrap()
                {
                    PrepareOutcome::Ready(p) => p,
                    _ => panic!("fixture prepare must create real pending intent"),
                };
                if published {
                    assert!(matches!(
                        writer.publish(&prepared).unwrap(),
                        PublishOutcome::Published(_)
                    ));
                }
            }
            let before_root = f.current_root();
            assert_eq!(before_root, Some(saved.root().clone()));
            let before_recovery = worker.recover_page(None).unwrap();
            assert!(before_recovery.diagnostics.is_empty());
            assert_eq!(before_recovery.candidates.len(), 1);
            assert_eq!(before_recovery.candidates[0].operation, operation);
            assert_eq!(
                before_recovery.candidates[0].state,
                if published {
                    RecoveryState::PublishedUncommitted
                } else {
                    RecoveryState::AssociationReady
                }
            );
            let before_files = f.history_files();
            assert!(worker
                .practice_attempt(&saved, time(), Some(time()), Some(time()))
                .is_err());
            assert!(worker
                .match_attempt(&saved, &heard(&saved), time())
                .is_err());
            assert_eq!(
                worker.recover_page(None).unwrap(),
                before_recovery,
                "pending operation lost or reclassified"
            );
            assert_eq!(f.current_root(), before_root);
            assert_eq!(f.history_files(), before_files);
            assert_eq!(
                worker.load_saved(saved.trial_id()).unwrap().trial(),
                saved.trial()
            );
        }
    }
    fn c07_request(saved: &SavedTrial, practice: bool) -> FrozenHistoryRequest {
        FrozenHistoryRequest::new(
            if practice {
                HistoryMutation::ConfirmPractice {
                    target: saved.target().clone(),
                    claim: PracticeClaim::Practice {
                        performed_at: time(),
                        self_speaker_confirmed_at: time(),
                        time_confirmed_at: time(),
                        duplicate_confirmed: false,
                    },
                    duplicate: None,
                }
            } else {
                HistoryMutation::AddMatchEvidence {
                    target: saved.target().clone(),
                    evidence: MatchEvidence::HumanConfirmed {
                        at: time(),
                        audio: saved.audio_hash().clone(),
                        reference: saved.reference_hash().clone(),
                    },
                }
            },
            vec![],
        )
        .unwrap()
    }
    fn c07_operation(n: u64) -> OperationId {
        OperationId::parse(&format!("77777777-7777-4777-8777-{n:012x}")).unwrap()
    }

    #[test]
    fn c07_confirmation_resume_never_rebases_old_intent_after_root_progress() {
        for practice in [false, true] {
            for published in [false, true] {
                let mut f = HistoryFixture::new();
                let saved = f.save_reference(8800);
                let request = c07_request(&saved, practice);
                let operation = c07_operation(2);
                {
                    let mut writer = HistoryWriter::new(
                        &mut f.storage,
                        &ProgressHistoryHead,
                        HistoryQuota::v1(),
                    )
                    .unwrap();
                    let prepared = match writer
                        .prepare(operation.clone(), Some(saved.root()), &request)
                        .unwrap()
                    {
                        PrepareOutcome::Ready(p) => p,
                        _ => panic!("fixture pending confirmation"),
                    };
                    if published {
                        assert!(matches!(
                            writer.publish(&prepared).unwrap(),
                            PublishOutcome::Published(_)
                        ));
                    }
                }
                f.save_reference(8801);
                let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
                let root = f.current_root();
                let before = f.history_files();
                let recovery = worker.recover_page(None).unwrap();
                assert!(recovery.candidates.iter().any(|c| c.operation == operation));
                // Test the writer authority directly, bypassing the earlier host check.
                {
                    let mut writer = HistoryWriter::new(
                        &mut f.storage,
                        &ProgressHistoryHead,
                        HistoryQuota::v1(),
                    )
                    .unwrap();
                    assert!(
                        matches!(writer.prepare(c07_operation(1),Some(saved.root()),&request),Err(e) if e.kind==HistoryErrorKind::Conflict)
                    );
                    assert!(
                        matches!(writer.resume(&operation,&request),Err(e) if e.kind==HistoryErrorKind::Conflict)
                    );
                }
                assert_eq!(f.current_root(), root);
                assert_eq!(
                    f.history_files(),
                    before,
                    "old intent or stored objects were rewritten"
                );
                assert_eq!(worker.recover_page(None).unwrap(), recovery);
                assert_eq!(
                    worker.load_saved(saved.trial_id()).unwrap().trial(),
                    saved.trial()
                );
            }
        }
    }

    #[test]
    fn c07_confirmation_commit_rechecks_same_trial_pending_operation() {
        for practice in [false, true] {
            let mut f = HistoryFixture::new();
            let saved = f.save_reference(8900);
            let request = c07_request(&saved, practice);
            let publication = {
                let mut writer =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                let prepared = match writer
                    .prepare(c07_operation(3), Some(saved.root()), &request)
                    .unwrap()
                {
                    PrepareOutcome::Ready(p) => p,
                    _ => panic!("fixture confirmation prepare"),
                };
                match writer.publish(&prepared).unwrap() {
                    PublishOutcome::Published(p) => p,
                    _ => panic!("fixture confirmation publish"),
                }
            };
            let other = FrozenHistoryRequest::new(
                HistoryMutation::AddAnalysisRun {
                    target: saved.target().clone(),
                    run: running_confirmation_fixture(&saved),
                },
                vec![],
            )
            .unwrap();
            {
                let mut writer =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                assert!(matches!(
                    writer
                        .prepare(c07_operation(4), Some(saved.root()), &other)
                        .unwrap(),
                    PrepareOutcome::Ready(_)
                ));
            }
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let before = f.history_files();
            let recovery = worker.recover_page(None).unwrap();
            assert_eq!(recovery.candidates.len(), 2, "both real intents must exist");
            assert!(
                matches!(f.storage.commit_history(&publication,None),Err(e) if e.kind==HistoryErrorKind::Busy)
            );
            assert_eq!(f.current_root(), Some(saved.root().clone()));
            assert_eq!(f.history_files(), before);
            assert_eq!(worker.recover_page(None).unwrap(), recovery);
            assert_eq!(
                worker.load_saved(saved.trial_id()).unwrap().trial(),
                saved.trial()
            );
        }
    }

    #[test]
    fn c07_committed_receipt_recovers_after_other_root_progress_without_new_confirmation() {
        use super::super::jobs_tests::{history_author_fault, HistoryAuthorFault};
        for practice in [false, true] {
            let f = HistoryFixture::new();
            let saved = f.save_reference(9000);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let attempt = if practice {
                worker
                    .practice_attempt(&saved, time(), Some(time()), Some(time()))
                    .unwrap()
            } else {
                worker
                    .match_attempt(&saved, &heard(&saved), time())
                    .unwrap()
            };
            let failed = history_author_fault(HistoryAuthorFault::BeforeReadback, || {
                worker.persist(&attempt, &AtomicBool::new(false))
            });
            assert!(matches!(failed.outcome, PersistOutcome::Unconfirmed(_)));
            let expected = worker.load_saved(saved.trial_id()).unwrap();
            let other = f.save_reference(9001);
            let root = f.current_root();
            let recovered = committed(worker.persist(&attempt, &AtomicBool::new(false)));
            assert_eq!(recovered.trial(), expected.trial());
            assert_eq!(f.current_root(), root);
            assert_eq!(
                worker.load_saved(other.trial_id()).unwrap().trial(),
                other.trial()
            );
            // First recovery may clean the committed intent. Later receipt reads
            // are completely idempotent and never republish the confirmation.
            let before = f.history_files();
            assert_eq!(
                committed(worker.persist(&attempt, &AtomicBool::new(false))).trial(),
                recovered.trial()
            );
            assert_eq!(f.history_files(), before);
        }
    }
    // Review regression fixture: use the real 4A J05a interruption workflow,
    // never mark an arbitrary intent Superseded or delete it to unblock tests.
    fn c08_superseded_fixture() -> (HistoryFixture, SavedTrial, std::path::PathBuf, Vec<u8>) {
        let mut f = HistoryFixture::new();
        let original = f.save_reference(9100);
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let running = running_confirmation_fixture(&original);
        let start = worker
            .freeze_mutation(
                HistoryMutation::AddAnalysisRun {
                    target: original.target().clone(),
                    run: running.clone(),
                },
                vec![],
            )
            .unwrap();
        let active = committed(worker.persist(&start, &AtomicBool::new(false)));
        let mut terminal = running.clone();
        terminal.state = AnalysisRunState::Failed;
        terminal.ended_at = Some(time());
        terminal.failure = Some(FailureCode {
            domain: FailureDomain::Analysis,
            code: "synthetic_failure".into(),
        });
        terminal.validate().unwrap();
        let operation = c07_operation(80);
        let request = FrozenHistoryRequest::new(
            HistoryMutation::AddAnalysisRun {
                target: active.target().clone(),
                run: terminal,
            },
            vec![],
        )
        .unwrap();
        {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let prepared = match writer
                .prepare(operation.clone(), Some(active.root()), &request)
                .unwrap()
            {
                PrepareOutcome::Ready(p) => p,
                _ => panic!("fixture terminal candidate must prepare"),
            };
            assert!(matches!(
                writer.publish(&prepared).unwrap(),
                PublishOutcome::Published(_)
            ));
        }
        let path = f.storage.dir.join(format!(
            "audio-history/recovery/{}.json",
            operation.as_str()
        ));
        let bytes = fs::read(&path).unwrap();
        let plan = worker
            .inspect_interrupted(original.trial_id(), &running.id)
            .unwrap();
        assert!(
            plan.candidates().iter().any(|c| c.operation == operation),
            "fixture pending terminal must be visible before explicit resolution"
        );
        let resolution = worker
            .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, time())
            .unwrap();
        let resolved = committed(worker.resolve_interrupted(
            original.trial_id(),
            &running.id,
            &resolution,
            &AtomicBool::new(false),
        ));
        assert_eq!(
            HistoryReader::new(&f.storage)
                .read_analysis(resolved.trial(), &running.id)
                .unwrap()
                .run
                .state,
            AnalysisRunState::Interrupted
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        // Establish verified Superseded through the existing classifier itself.
        // This is a fixture precondition, not the confirmation behavior oracle.
        let mut superseded = std::collections::BTreeMap::new();
        {
            let writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let page = writer.recover_page(None, Some(&mut superseded));
            assert!(page.diagnostics.is_empty());
        }
        assert!(
            superseded.contains_key(&operation),
            "fixture did not establish verified Superseded"
        );
        assert!(worker
            .recover_page(None)
            .unwrap()
            .candidates
            .iter()
            .any(|c| c.operation == operation && c.state == RecoveryState::Conflict));
        (f, resolved, path, bytes)
    }

    #[test]
    fn c08_verified_superseded_intent_allows_both_confirmations_without_deleting_old_bytes() {
        for practice_first in [false, true] {
            let (f, mut current, path, bytes) = c08_superseded_fixture();
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            for practice in [practice_first, !practice_first] {
                let attempt = if practice {
                    worker.practice_attempt(&current, time(), Some(time()), Some(time()))
                } else {
                    worker.match_attempt(&current, &heard(&current), time())
                }
                .expect("verified Superseded must not permanently block confirmation");
                let saved = committed(worker.persist(&attempt, &AtomicBool::new(false)));
                assert_eq!(saved.trial().input, current.trial().input);
                current = saved;
                assert_eq!(fs::read(&path).unwrap(), bytes);
            }
            assert!(matches!(
                current.trial().claim,
                PracticeClaim::Practice { .. }
            ));
            assert_eq!(current.trial().match_evidence.len(), 1);
            assert_eq!(
                worker.load_saved(current.trial_id()).unwrap().trial(),
                current.trial()
            );
        }
    }

    #[test]
    fn c08_superseded_old_intent_does_not_hide_a_new_unresolved_operation() {
        let (mut f, current, path, bytes) = c08_superseded_fixture();
        let mut new_run = running_confirmation_fixture(&current);
        new_run.id = RunId::parse("11111111-1111-4111-8111-000000000099").unwrap();
        let request = FrozenHistoryRequest::new(
            HistoryMutation::AddAnalysisRun {
                target: current.target().clone(),
                run: new_run,
            },
            vec![],
        )
        .unwrap();
        {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            assert!(matches!(
                writer
                    .prepare(c07_operation(81), Some(current.root()), &request)
                    .unwrap(),
                PrepareOutcome::Ready(_)
            ));
        }
        let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
        let before = f.history_files();
        let root = f.current_root();
        let candidates = worker.recover_page(None).unwrap();
        assert_eq!(candidates.candidates.len(), 2);
        assert!(worker
            .practice_attempt(&current, time(), Some(time()), Some(time()))
            .is_err());
        assert!(worker
            .match_attempt(&current, &heard(&current), time())
            .is_err());
        assert_eq!(f.current_root(), root);
        assert_eq!(f.history_files(), before);
        assert_eq!(worker.recover_page(None).unwrap(), candidates);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn c09_confirmation_receipt_replays_through_later_same_trial_confirmation_in_both_orders() {
        use super::super::jobs_tests::{history_author_fault, HistoryAuthorFault};
        for practice_first in [false, true] {
            for unconfirmed in [false, true] {
                let f = HistoryFixture::new();
                let original = f.save_reference(9200);
                let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
                let first = if practice_first {
                    worker
                        .practice_attempt(&original, time(), Some(time()), Some(time()))
                        .unwrap()
                } else {
                    worker
                        .match_attempt(&original, &heard(&original), time())
                        .unwrap()
                };
                if unconfirmed {
                    let failed = history_author_fault(HistoryAuthorFault::BeforeReadback, || {
                        worker.persist(&first, &AtomicBool::new(false))
                    });
                    assert!(matches!(failed.outcome, PersistOutcome::Unconfirmed(_)));
                } else {
                    committed(worker.persist(&first, &AtomicBool::new(false)));
                }
                let after_first = worker.load_saved(original.trial_id()).unwrap();
                let second = if practice_first {
                    worker
                        .match_attempt(&after_first, &heard(&after_first), time())
                        .unwrap()
                } else {
                    worker
                        .practice_attempt(&after_first, time(), Some(time()), Some(time()))
                        .unwrap()
                };
                let latest = committed(worker.persist(&second, &AtomicBool::new(false)));
                assert!(matches!(
                    latest.trial().claim,
                    PracticeClaim::Practice { .. }
                ));
                assert_eq!(latest.trial().match_evidence.len(), 1);
                assert_eq!(latest.trial().input, original.trial().input);
                let root = f.current_root();
                let recovered = committed(worker.persist(&first, &AtomicBool::new(false)));
                assert_eq!(recovered.trial(),latest.trial(),"earlier receipt must validate its recorded revision and return the latest unchanged trial");
                assert_eq!(f.current_root(), root);
                // Initial recovery may clean its old committed intent only.
                let before = f.history_files();
                for attempt in [&first, &second, &first] {
                    assert_eq!(
                        committed(worker.persist(attempt, &AtomicBool::new(false))).trial(),
                        latest.trial()
                    );
                    assert_eq!(f.current_root(), root);
                    assert_eq!(f.history_files(), before);
                }
            }
        }
    }
    // C10: a new explicit same-kind confirmation on the current root may replace
    // the authority of a valid stale-root confirmation, never its bytes/operation.
    fn c10_pending(
        f: &mut HistoryFixture,
        saved: &SavedTrial,
        practice: bool,
        n: u64,
        publish: bool,
    ) -> (
        OperationId,
        FrozenHistoryRequest,
        std::path::PathBuf,
        Vec<u8>,
    ) {
        let operation = c07_operation(n);
        let request = c07_request(saved, practice);
        {
            let mut writer =
                HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                    .unwrap();
            let prepared = match writer
                .prepare(operation.clone(), Some(saved.root()), &request)
                .unwrap()
            {
                PrepareOutcome::Ready(p) => p,
                _ => panic!("valid pending confirmation fixture"),
            };
            if publish {
                assert!(matches!(
                    writer.publish(&prepared).unwrap(),
                    PublishOutcome::Published(_)
                ));
            }
        }
        let path = f.storage.dir.join(format!(
            "audio-history/recovery/{}.json",
            operation.as_str()
        ));
        let bytes = fs::read(&path).unwrap();
        (operation, request, path, bytes)
    }
    fn c10_fresh(
        worker: &HistoryWorker,
        saved: &SavedTrial,
        practice: bool,
    ) -> Result<SaveAttempt, HistoryError> {
        let confirmed = fixed_at(DAY_START_UTC_MS + 1234, 540);
        if practice {
            worker.practice_attempt(saved, confirmed, Some(confirmed), Some(confirmed))
        } else {
            worker.match_attempt(saved, &heard(saved), confirmed)
        }
    }
    fn c10_fresh_same_kind(practice: bool) {
        for published in [false, true] {
            let mut f = HistoryFixture::new();
            let original = f.save_reference(9300);
            let (old, request, path, bytes) =
                c10_pending(&mut f, &original, practice, 100, published);
            let unrelated = f.save_reference(9301);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let latest = worker.load_saved(original.trial_id()).unwrap();
            assert_ne!(latest.root(), original.root());
            assert_eq!(latest.target(), original.target());
            let before = f.history_files();
            {
                let mut writer =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                assert!(
                    matches!(writer.resume(&old,&request),Err(e) if e.kind==HistoryErrorKind::Conflict)
                );
            }
            assert_eq!(
                f.history_files(),
                before,
                "old resume cannot rewrite its intent"
            );
            let fresh = c10_fresh(&worker, &latest, practice)
                .expect("current-root explicit same-kind confirmation must remain usable");
            assert_ne!(fresh.operation(), &old);
            assert_eq!(fresh.base(), Some(latest.root()));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            let saved = committed(worker.persist(&fresh, &AtomicBool::new(false)));
            assert_eq!(saved.trial().input, original.trial().input);
            let confirmed = fixed_at(DAY_START_UTC_MS + 1234, 540);
            if practice {
                assert_eq!(
                    saved.trial().claim,
                    PracticeClaim::Practice {
                        performed_at: confirmed,
                        self_speaker_confirmed_at: confirmed,
                        time_confirmed_at: confirmed,
                        duplicate_confirmed: false
                    }
                );
                assert!(saved.trial().match_evidence.is_empty());
            } else {
                assert_eq!(saved.trial().claim, PracticeClaim::Reference);
                assert_eq!(
                    saved.trial().match_evidence,
                    vec![MatchEvidence::HumanConfirmed {
                        at: confirmed,
                        audio: original.audio_hash().clone(),
                        reference: original.reference_hash().clone()
                    }]
                );
            }
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(
                worker.load_saved(unrelated.trial_id()).unwrap().trial(),
                unrelated.trial()
            );
            let root = f.current_root();
            let after = f.history_files();
            {
                let mut writer =
                    HistoryWriter::new(&mut f.storage, &ProgressHistoryHead, HistoryQuota::v1())
                        .unwrap();
                assert!(
                    matches!(writer.resume(&old,&request),Err(e) if e.kind==HistoryErrorKind::Conflict)
                );
            }
            assert_eq!(f.current_root(), root);
            assert_eq!(f.history_files(), after);
            assert_eq!(
                committed(worker.persist(&fresh, &AtomicBool::new(false))).trial(),
                saved.trial()
            );
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn c10_new_practice_confirmation_on_current_root_succeeds_without_reusing_stale_operation() {
        c10_fresh_same_kind(true);
    }
    #[test]
    fn c10_new_match_confirmation_on_current_root_succeeds_without_reusing_stale_operation() {
        c10_fresh_same_kind(false);
    }

    #[test]
    fn c10_same_root_pending_confirmation_is_not_superseded_by_another_explicit_confirmation() {
        for practice in [false, true] {
            let mut f = HistoryFixture::new();
            let saved = f.save_reference(9400);
            c10_pending(&mut f, &saved, practice, 101, false);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let latest = worker.load_saved(saved.trial_id()).unwrap();
            assert_eq!(latest.root(), saved.root());
            let before = f.history_files();
            let root = f.current_root();
            let recovery = worker.recover_page(None).unwrap();
            assert!(c10_fresh(&worker, &latest, practice).is_err());
            assert_eq!(f.current_root(), root);
            assert_eq!(f.history_files(), before);
            assert_eq!(worker.recover_page(None).unwrap(), recovery);
        }
    }

    #[test]
    fn c10_stale_other_kind_or_damaged_confirmation_never_gains_replacement_authority() {
        for practice in [false, true] {
            for damaged in [false, true] {
                let mut f = HistoryFixture::new();
                let saved = f.save_reference(9500);
                let (_old, _request, path, _bytes) = c10_pending(
                    &mut f,
                    &saved,
                    if damaged { practice } else { !practice },
                    102,
                    true,
                );
                f.save_reference(9501);
                if damaged {
                    fs::write(&path, b"{invalid synthetic intent").unwrap();
                }
                let worker = HistoryWorker::for_store(&f.storage).unwrap();
                let latest = worker.load_saved(saved.trial_id()).unwrap();
                let before = f.history_files();
                let root = f.current_root();
                assert!(c10_fresh(&worker, &latest, practice).is_err());
                assert_eq!(f.current_root(), root);
                assert_eq!(f.history_files(), before);
                assert_eq!(
                    worker.load_saved(saved.trial_id()).unwrap().trial(),
                    saved.trial()
                );
            }
        }
    }

    #[test]
    fn c10_replaceable_stale_confirmation_does_not_hide_current_root_unresolved_operation() {
        for practice in [false, true] {
            let mut f = HistoryFixture::new();
            let saved = f.save_reference(9600);
            c10_pending(&mut f, &saved, practice, 103, true);
            f.save_reference(9601);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let latest = worker.load_saved(saved.trial_id()).unwrap();
            c10_pending(&mut f, &latest, practice, 104, false);
            let before = f.history_files();
            let root = f.current_root();
            let recovery = worker.recover_page(None).unwrap();
            assert_eq!(recovery.candidates.len(), 2);
            assert!(c10_fresh(&worker, &latest, practice).is_err());
            assert_eq!(f.current_root(), root);
            assert_eq!(f.history_files(), before);
            assert_eq!(worker.recover_page(None).unwrap(), recovery);
        }
    }

    #[test]
    fn c10_stale_confirmation_remains_visible_as_conflict_without_recovery_approval() {
        for practice in [false, true] {
            let mut f = HistoryFixture::new();
            let saved = f.save_reference(9700);
            let (old, _request, path, bytes) = c10_pending(&mut f, &saved, practice, 105, true);
            let mut worker = HistoryWorker::for_store(&f.storage).unwrap();
            let prior = worker.recovery_overview(None).unwrap();
            let approval = prior
                .approval(&old)
                .expect("current-root pending fixture has a reviewable recovery candidate")
                .clone();
            f.save_reference(9701);
            let root = f.current_root();
            let before = f.history_files();
            let overview = worker.recovery_overview(None).unwrap();
            let row = overview
                .page
                .candidates
                .iter()
                .find(|c| c.operation == old)
                .expect("stale confirmation is retained and remains visible");
            assert_eq!(row.state, RecoveryState::Conflict);
            assert!(
                overview.approval(&old).is_none(),
                "stale confirmation must not offer resume approval"
            );
            assert!(!overview.terminals.contains_key(&old));
            assert!(
                worker.reviewed_recovery(&approval, vec![]).is_err(),
                "old approval must not re-authorize stale confirmation"
            );
            assert_eq!(f.current_root(), root);
            assert_eq!(f.history_files(), before);
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}
