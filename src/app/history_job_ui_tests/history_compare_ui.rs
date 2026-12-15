//! Independent B01/B02 renderer oracle. The vertical fixture exercises I7 separately.
use super::*;
use crate::app::audio_history_compare_ui::{draw_comparison, test_support as c};
use crate::app::audio_history_ui::{test_support as b, Action};
use acoustic_analysis::{
    MissingReason,
    SampleValue::{self, DigitalSilence, Finite, Missing},
};
use c::{Metric, Surface};
use wordweave5::audio_history::{compare::*, jobs::*, *};

const MIDNIGHT: i64 = 1_797_346_800_000; // 2026-12-16 00:00 at +09:00
const NEXT_DAY: i64 = MIDNIGHT + 86_400_000;
const SERIES: [u32; 4] = [8, 5, 4, 2]; // Deliberately differs from TrialId order.

fn id(n: u32) -> TrialId {
    TrialId::parse(&format!("10000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn run(n: u32) -> RunId {
    RunId::parse(&format!("20000000-0000-4000-8000-{n:012x}")).unwrap()
}
fn blob(n: u32) -> BlobRef {
    BlobRef {
        sha256: Sha256::parse(&format!("{n:064x}")).unwrap(),
        bytes: 100,
    }
}
fn at(utc_millis: i64, offset_minutes: i16) -> RecordedAt {
    RecordedAt {
        utc_millis,
        offset_minutes,
    }
}

fn values(
    hz: SampleValue,
    db: SampleValue,
    seconds: f64,
    low: f64,
    fraction: f64,
) -> ComparisonValues {
    ComparisonValues {
        f0_median_hz: hz.clone(),
        f0_p10_hz: match hz {
            Finite(hz) => Finite(hz - 12.0),
            _ => hz.clone(),
        },
        f0_p90_hz: match hz {
            Finite(hz) => Finite(hz + 17.0),
            _ => hz.clone(),
        },
        f0_valid_fraction: if matches!(hz, Finite(_)) {
            Finite(0.375)
        } else {
            Finite(0.0)
        },
        rms_dbfs: db,
        duration_seconds: seconds,
        low_seconds: low,
        low_fraction: fraction,
    }
}

fn row(
    n: u32,
    ordinal: u64,
    time: RecordedAt,
    values: Option<ComparisonValues>,
    reasons: Vec<ExclusionReason>,
) -> HistoryRow {
    HistoryRow {
        target: TrialTarget {
            id: id(n),
            expected: blob(n + 100),
        },
        summary: TrialSummary {
            id: id(n),
            admitted_sequence: ordinal,
            created_at: at(NEXT_DAY + 12_000, 0),
            performed_at: (!reasons.contains(&ExclusionReason::ReferenceAudio)).then_some(time),
            original: blob(n),
            selected_run: values.as_ref().map(|_| run(n)),
            run_state: values.as_ref().map(|_| {
                if n == 5 {
                    AnalysisRunState::Partial
                } else {
                    AnalysisRunState::Complete
                }
            }),
            match_state: MatchState::Human,
            evidence: vec![],
            unavailable_evidence: vec![],
            values,
            quality: vec![],
            capture_warnings: vec![],
            duplicate_confirmed: Some(false),
            trashed: reasons.contains(&ExclusionReason::Trashed),
        },
        analysis_runs: if n == 4 {
            vec![run(104), run(4)]
        } else {
            vec![run(n)]
        },
        advice_runs: vec![],
        cohort: None,
        reasons,
        duplicates: DuplicateSummary {
            records_with_same_bytes: 1,
            unconfirmed_practice_records: 0,
        },
        original_available: true,
    }
}

fn baseline() -> ComparisonBasis {
    use acoustic_analysis::{
        AnalysisProfile, AnalysisReport, AnalysisStatus, EngineIdentity, Measures, PitchMeasure,
        TimedValue,
    };
    let time = at(MIDNIGHT - 1, 0);
    let reference = "The fixed synthetic sentence.";
    let mut capture = CaptureProfile {
        device: Some("合成マイク".into()),
        distance: Some("20 cm".into()),
        gain: Some("固定".into()),
        environment: Some("合成室".into()),
        confirmed_at: Some(time),
        version: blob(12).sha256,
    };
    capture.version = hash_capture(&capture).unwrap();
    let trial = TrialRevision {
        schema_version: 1,
        id: id(8),
        revision: 1,
        previous: None,
        created_at: time,
        input: FrozenInput {
            audio: AudioSnapshot {
                original: blob(8),
                format: AudioFormat::Wav,
                rate: 8_000,
                channels: 1,
                frames: 800,
                origin: Origin::CapturedWav,
                warnings: vec![],
            },
            reference: ReferenceSnapshot {
                text: reference.into(),
                sha256: hash_reference(reference).unwrap(),
                source: Some(SourceTag {
                    host: "synthetic-host".into(),
                    id: "synthetic-material".into(),
                    version: "1".into(),
                }),
            },
            goal: None,
            capture,
        },
        claim: PracticeClaim::Practice {
            performed_at: time,
            self_speaker_confirmed_at: time,
            time_confirmed_at: time,
            duplicate_confirmed: false,
        },
        match_evidence: vec![MatchEvidence::HumanConfirmed {
            at: time,
            audio: blob(8).sha256,
            reference: hash_reference(reference).unwrap(),
        }],
        analysis: BTreeMap::from([(run(8), blob(18))]),
        advice: BTreeMap::new(),
        reflections: vec![],
        trashed_at: None,
    };
    let run = AnalysisRun {
        schema_version: 1,
        id: run(8),
        trial: id(8),
        audio: blob(8).sha256,
        pcm: blob(32).sha256,
        decoder: DecoderIdentity {
            name: "synthetic-pcm".into(),
            version: "1".into(),
            binary_sha256: Some(blob(33).sha256),
        },
        profile: AnalysisProfile::v1(),
        state: AnalysisRunState::Complete,
        started_at: time,
        ended_at: Some(time),
        result: Some(blob(19)),
        failure: None,
    };
    let report = AnalysisReport {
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
            binary_sha256: Some(blob(34).sha256.as_str().into()),
            script_sha256: Some(blob(35).sha256.as_str().into()),
        }),
        status: AnalysisStatus::Complete,
        quality: vec![],
        measures: Measures {
            duration_seconds: 0.1,
            rms_dbfs: Finite(-19.0),
            rms_frames: (0_u32..10)
                .map(|k| {
                    let start = k * 80;
                    TimedValue {
                        time_seconds: f64::from(start + (start + 200).min(800)) / 16_000.0,
                        value: Finite(-19.0),
                    }
                })
                .collect(),
            low_intervals: vec![],
            low_total_seconds: 0.0,
            low_fraction: 0.0,
            pitch: PitchMeasure {
                frames: vec![TimedValue {
                    time_seconds: 0.03,
                    value: Finite(143.0),
                }],
                median_hz: Finite(143.0),
                p10_hz: Finite(143.0),
                p90_hz: Finite(143.0),
                valid_frame_fraction: Finite(1.0),
            },
        },
    };
    let prepared = prepare_trial(
        TrialInput {
            trial: &trial,
            admitted_sequence: 1,
            analysis: Some(SelectedAnalysis {
                id: &run.id,
                read: AnalysisRead::Available {
                    run: &run,
                    report: Some(&report),
                },
            }),
        },
        std::iter::empty(),
    )
    .expect("synthetic cohort DTO contracts");
    // I7 establishes only whether the baseline conditions are known. All display
    // values, ordering and inclusion assertions are independent of this result.
    ComparisonBasis {
        trial: trial.id,
        run: run.id,
        cohort: prepared.cohort().expect("known baseline").clone(),
    }
}

fn view(visible: &[u32]) -> HistoryViewModel {
    use ExclusionReason::{Different, ReferenceAudio, Trashed, Unknown};
    let rows = [
        row(
            8,
            1,
            at(MIDNIGHT - 1, 0),
            Some(values(Finite(143.0), Finite(-19.0), 1.0, 0.0, 0.0)),
            vec![],
        ),
        row(
            5,
            2,
            at(MIDNIGHT, 540),
            Some(values(
                Missing(MissingReason::Unvoiced),
                DigitalSilence,
                2.0,
                2.0,
                1.0,
            )),
            vec![],
        ),
        row(
            4,
            3,
            at(NEXT_DAY, -300),
            Some(values(Finite(123.0), Finite(-12.5), 1.2, 0.45, 0.375)),
            vec![],
        ),
        row(
            2,
            4,
            at(NEXT_DAY, 840),
            Some(values(Finite(123.0), Finite(-12.5), 1.2, 0.45, 0.375)),
            vec![],
        ),
        row(
            9,
            5,
            at(NEXT_DAY, 540),
            None,
            vec![ReferenceAudio, Unknown(Condition::Device)],
        ),
        row(
            10,
            6,
            at(NEXT_DAY, 540),
            None,
            vec![
                Trashed,
                Different(Condition::Engine),
                Different(Condition::Rate),
            ],
        ),
        row(
            11,
            7,
            at(NEXT_DAY, 540),
            None,
            vec![Unknown(Condition::Device)],
        ),
    ]
    .into_iter()
    .map(|row| (row.target.id.clone(), row))
    .collect::<BTreeMap<_, _>>();
    let selection = Selection {
        first: Some(id(8)),
        previous: Some(id(4)),
        current: Some(id(2)),
    };
    let outside = |n| (!visible.contains(&n)).then(|| id(n));
    HistoryViewModel {
        root: Some(RootRef::new(blob(900))),
        display_generation: 1,
        selected: rows
            .iter()
            .map(|(id, row)| (id.clone(), row.summary.selected_run.clone()))
            .collect(),
        baseline: Some(baseline()),
        baseline_issue: None,
        current_unavailable: false,
        detail: None,
        rows,
        practice_order: [8, 5, 4, 2, 11].map(id).to_vec(),
        reference_order: vec![id(9)],
        points: SERIES.map(id).to_vec(),
        selection,
        excluded_count: 3,
        reason_counts: BTreeMap::from([
            (ReferenceAudio, 1),
            (Trashed, 1),
            (Unknown(Condition::Device), 2),
            (Different(Condition::Engine), 1),
            (Different(Condition::Rate), 1),
        ]),
        duplicate_scope: DuplicateScope::Complete,
        unavailable_trial_count: 0,
        session_budget_exhausted: false,
        diagnostics: vec![],
        visible_practice: visible.iter().copied().map(id).collect(),
        visible_reference: vec![],
        visible_points: visible.iter().copied().map(id).collect(),
        outside_period: Selection {
            first: outside(8),
            previous: outside(4),
            current: outside(2),
        },
        totals: HistoryCounts {
            practice: 5,
            reference: 1,
            points: 4,
        },
    }
}

fn render(
    ctx: &egui::Context,
    size: egui::Vec2,
    view: &HistoryViewModel,
    detail: Option<&HistoryDetail>,
    events: Vec<egui::Event>,
) -> (egui::FullOutput, Option<Action>) {
    let mut action = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Use the same scrolling policy as the permanent history modal.
                egui::ScrollArea::vertical().animated(false).show(ui, |ui| {
                    b::begin_frame(ui);
                    action = draw_comparison(ui, view, detail, 540);
                });
            });
        },
    );
    (output, action)
}

fn render_fixture() -> Fixture {
    let mut fixture = Fixture::with_reference(false, false, Some("The sun is ___.".into()));
    u::close_reading(&mut fixture.app).unwrap();
    // Retain the application's actual font definitions and clear the dialog's
    // previous modal input layer before running the standalone comparison.
    let _ = fixture.ctx.run(egui::RawInput::default(), |_| {});
    fixture
}

fn text_of(output: &egui::FullOutput) -> String {
    let mut text = String::new();
    for shape in &output.shapes {
        harness_tests::shape_text(&shape.shape, &mut text);
    }
    text
}

fn contains_segment(shape: &egui::Shape, expected: [egui::Pos2; 2]) -> bool {
    match shape {
        egui::Shape::LineSegment { points, .. } => {
            *points == expected || *points == [expected[1], expected[0]]
        }
        egui::Shape::Path(path) => path
            .points
            .windows(2)
            .any(|p| p == expected || p == [expected[1], expected[0]]),
        egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains_segment(shape, expected)),
        _ => false,
    }
}

fn contains_dot(shape: &egui::Shape, expected: egui::Pos2) -> bool {
    match shape {
        egui::Shape::Circle(dot) => dot.center == expected && dot.radius > 0.0,
        egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains_dot(shape, expected)),
        _ => false,
    }
}

#[test]
fn b01_painted_table_retains_saved_units_versions_zero_and_exclusion_counts() {
    let fixture = render_fixture();
    let view = view(&SERIES);
    let (out, _) = render(
        &fixture.ctx,
        egui::vec2(1280.0, 3600.0),
        &view,
        None,
        vec![],
    );
    let text = text_of(&out);
    assert!(text.contains("数値の変化"));
    let frame = c::capture(&fixture.ctx);
    let mut expected = BTreeMap::from([
        (Metric::F0, (Finite(123.0), "Hz")),
        (Metric::F0P10, (Finite(111.0), "Hz")),
        (Metric::F0P90, (Finite(140.0), "Hz")),
        (Metric::F0Valid, (Finite(0.375), "%")),
        (Metric::Rms, (Finite(-12.5), "dBFS")),
        (Metric::Duration, (Finite(1.2), "秒")),
        (Metric::LowSeconds, (Finite(0.45), "秒")),
        (Metric::LowFraction, (Finite(0.375), "%")),
    ]);
    for item in frame
        .cells
        .iter()
        .filter(|cell| cell.surface == Surface::Table && cell.trial == id(4))
    {
        assert_eq!(item.run, run(4));
        let (value, unit) = expected
            .remove(&item.metric)
            .expect("one table cell per metric and selected run");
        assert_eq!(item.value, value);
        assert_eq!(item.unit, unit);
        assert!(
            text.contains(&item.text),
            "recorded numeric cell must be painted"
        );
        if let Finite(value) = value {
            let rendered = item.text.replace(unit, "").trim().parse::<f64>().unwrap();
            let displayed = if unit == "%" { value * 100.0 } else { value };
            assert!((rendered - displayed).abs() < 0.005, "{} {unit}", item.text);
        }
    }
    assert!(expected.is_empty(), "table omitted metrics: {expected:?}");
    assert!(text.contains(run(4).as_str()));
    assert!(
        !text.contains(run(104).as_str()),
        "unselected reanalysis leaked into comparison table"
    );
    assert!(frame.cells.iter().any(|cell| cell.trial == id(8)
        && cell.metric == Metric::LowSeconds
        && cell.value == Finite(0.0)));
    assert!(frame.cells.iter().any(|cell| cell.trial == id(5)
        && cell.metric == Metric::F0
        && cell.value == Missing(MissingReason::Unvoiced)));
    assert!(frame.cells.iter().any(|cell| cell.trial == id(5)
        && cell.metric == Metric::Rms
        && cell.value == DigitalSilence));
    for label in ["デジタル無音", "無声", "除外", "3件", "参考音声", "ごみ箱"] {
        assert!(
            text.contains(label),
            "required rendered comparison state: {label}"
        );
    }
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let label_total = compact
        .split_once("除外")
        .expect("visible aggregate exclusion total")
        .1;
    assert!(label_total
        .chars()
        .take(10)
        .collect::<String>()
        .contains("3件"));
    for item in [
        "参考音声1件",
        "ごみ箱1件",
        "条件不明（録音機器）2件",
        "条件相違（解析エンジン）1件",
        "条件相違（サンプルレート）1件",
        "条件が異なる試行1件",
    ] {
        assert!(
            compact.contains(item),
            "missing or miscounted exclusion breakdown: {item}"
        );
    }
    assert!(!frame
        .points
        .iter()
        .any(|point| [id(9), id(10), id(11)].contains(&point.trial)));
    for label in ["総合点", "上達しました", "改善しました"] {
        assert!(!text.contains(label));
    }
}

#[test]
fn b01_each_missing_reason_and_unread_head_count_is_visible_without_inventing_values() {
    let fixture = render_fixture();
    for (reason, tokens) in [
        (MissingReason::Unvoiced, &["無声"][..]),
        (MissingReason::TooShort, &["短"][..]),
        (
            MissingReason::BackendUnavailable,
            &["利用でき", "依存", "未導入", "利用不可", "見つかり"][..],
        ),
        (MissingReason::BackendFailed, &["失敗"][..]),
        (MissingReason::InvalidOutput, &["不正", "無効"][..]),
    ] {
        let mut partial = view(&[5]);
        let values = partial
            .rows
            .get_mut(&id(5))
            .unwrap()
            .summary
            .values
            .as_mut()
            .unwrap();
        values.f0_median_hz = Missing(reason);
        values.f0_p10_hz = Missing(reason);
        values.f0_p90_hz = Missing(reason);
        if reason != MissingReason::Unvoiced {
            values.f0_valid_fraction = Missing(reason);
        }
        let (out, _) = render(
            &fixture.ctx,
            egui::vec2(1280., 3600.),
            &partial,
            None,
            vec![],
        );
        let frame = c::capture(&fixture.ctx);
        assert!(!frame
            .points
            .iter()
            .any(|p| p.metric == Metric::F0 || p.metric == Metric::Rms));
        let cell = frame
            .cells
            .iter()
            .find(|cell| cell.metric == Metric::F0 && cell.trial == id(5))
            .unwrap();
        assert_eq!(cell.value, Missing(reason));
        assert!(
            tokens.iter().any(|token| cell.text.contains(token)),
            "reason {reason:?} displayed as {:?}",
            cell.text
        );
        assert!(text_of(&out).contains(&cell.text));
        assert!(frame.cells.iter().any(|cell| cell.trial == id(5)
            && cell.metric == Metric::Duration
            && cell.value == Finite(2.0)));
    }
    // An incomplete duplicate inventory excludes readable rows, while the two
    // unread heads remain outside the readable-row exclusion count.
    let mut unread = view(&[]);
    unread.duplicate_scope = DuplicateScope::Incomplete;
    unread.unavailable_trial_count = 2;
    unread.points.clear();
    unread.selection = Selection::default();
    unread.outside_period = Selection::default();
    unread.totals.points = 0;
    unread.excluded_count = 7;
    for row in unread.rows.values_mut() {
        row.reasons.push(ExclusionReason::DuplicateScopeIncomplete);
    }
    unread
        .reason_counts
        .insert(ExclusionReason::DuplicateScopeIncomplete, 7);
    let (out, _) = render(
        &fixture.ctx,
        egui::vec2(1280., 3600.),
        &unread,
        None,
        vec![],
    );
    let text = text_of(&out);
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(compact
        .split_once("除外")
        .unwrap()
        .1
        .chars()
        .take(10)
        .collect::<String>()
        .contains("7件"));
    assert!(text
        .lines()
        .any(|line| line.contains("2件") && (line.contains("未読") || line.contains("読取不能"))));
    assert!(c::capture(&fixture.ctx).points.is_empty());
}

#[test]
fn b02_actual_paint_only_links_adjacent_finite_samples_at_utc_coordinates() {
    let fixture = render_fixture();
    let (out, _) = render(
        &fixture.ctx,
        egui::vec2(1280.0, 3600.0),
        &view(&SERIES),
        None,
        vec![],
    );
    let frame = c::capture(&fixture.ctx);
    let text = text_of(&out);
    for (metric, unit, finite_ids, expected_links) in [
        (Metric::F0, "Hz", &[8, 4, 2][..], &[(4, 2)][..]),
        (Metric::Rms, "dBFS", &[8, 4, 2][..], &[(4, 2)][..]),
        (
            Metric::Duration,
            "秒",
            &SERIES[..],
            &[(8, 5), (5, 4), (4, 2)][..],
        ),
        (
            Metric::LowSeconds,
            "秒",
            &SERIES[..],
            &[(8, 5), (5, 4), (4, 2)][..],
        ),
        (
            Metric::LowFraction,
            "%",
            &SERIES[..],
            &[(8, 5), (5, 4), (4, 2)][..],
        ),
    ] {
        let axis = frame
            .axes
            .iter()
            .find(|axis| axis.metric == metric)
            .expect("one visible unit axis");
        assert_eq!(axis.unit, unit);
        assert!(axis.rect.is_finite());
        assert_eq!(axis.tick_labels.len(), 4);
        for label in &axis.tick_labels {
            assert!(text.contains(label), "axis tick was not painted: {label}");
        }
        assert!(axis.x_min <= (MIDNIGHT - 1) as f64 && axis.x_max >= NEXT_DAY as f64);
        assert!(axis.y_min.is_finite() && axis.y_max.is_finite() && axis.y_min < axis.y_max);
        match metric {
            Metric::Rms => assert_eq!(axis.y_max, 0.0),
            Metric::LowFraction => assert_eq!((axis.y_min, axis.y_max), (0.0, 100.0)),
            _ => assert!(axis.y_min <= 0.0 && axis.y_max >= 0.0),
        }
        let points: Vec<_> = frame.points.iter().filter(|p| p.metric == metric).collect();
        assert_eq!(
            points.iter().map(|p| p.trial.clone()).collect::<Vec<_>>(),
            finite_ids.iter().copied().map(id).collect::<Vec<_>>()
        );
        assert!(points
            .iter()
            .all(|p| p.position.is_finite() && axis.rect.contains(p.position)));
        for p in &points {
            assert!(out.shapes.iter().any(|shape| {
                shape.clip_rect.contains(p.position) && contains_dot(&shape.shape, p.position)
            }));
            let x_ratio = (p.utc_millis as f64 - axis.x_min) / (axis.x_max - axis.x_min);
            let physical_value = if metric == Metric::LowFraction {
                p.value * 100.0
            } else {
                p.value
            };
            let y_ratio = (physical_value - axis.y_min) / (axis.y_max - axis.y_min);
            assert!(
                (p.position.x - (axis.rect.left() + axis.rect.width() * x_ratio as f32)).abs()
                    <= 0.5
            );
            assert!(
                (p.position.y - (axis.rect.bottom() - axis.rect.height() * y_ratio as f32)).abs()
                    <= 0.5
            );
        }
        assert_eq!(points[0].utc_millis, MIDNIGHT - 1);
        assert_eq!(points[points.len() - 2].utc_millis, NEXT_DAY);
        assert_eq!(
            points[points.len() - 2].position.x,
            points.last().unwrap().position.x
        );
        let links: Vec<_> = frame.links.iter().filter(|l| l.metric == metric).collect();
        assert_eq!(
            links
                .iter()
                .map(|l| (l.from.clone(), l.to.clone()))
                .collect::<Vec<_>>(),
            expected_links
                .iter()
                .map(|&(a, b)| (id(a), id(b)))
                .collect::<Vec<_>>()
        );
        for link in links {
            let from = points
                .iter()
                .find(|p| p.trial == link.from)
                .unwrap()
                .position;
            let to = points.iter().find(|p| p.trial == link.to).unwrap().position;
            assert_eq!(link.segment, [from, to]);
            // A simultaneous equal-valued pair has a degenerate segment.
            if from != to {
                assert!(out
                    .shapes
                    .iter()
                    .any(|s| contains_segment(&s.shape, link.segment)));
            }
        }
    }
    assert!(text.contains("+09:00"));
    assert_eq!(
        frame
            .ranges
            .iter()
            .map(|r| (r.trial.clone(), r.from_hz, r.to_hz))
            .collect::<Vec<_>>(),
        vec![
            (id(8), 131.0, 160.0),
            (id(4), 111.0, 140.0),
            (id(2), 111.0, 140.0)
        ]
    );
    for range in &frame.ranges {
        assert_ne!(range.segment[0].y, range.segment[1].y);
        assert!(out
            .shapes
            .iter()
            .any(|s| contains_segment(&s.shape, range.segment)));
    }
}

#[test]
fn b02_no_fake_points_for_empty_slice_missing_pitch_or_coincident_constant_axes() {
    let fixture = render_fixture();
    for (rows, expected_points) in [
        (&[][..], 0),
        (&[5][..], 3),
        (&[4, 2][..], 10),
        (&[8, 4][..], 10),
    ] {
        let (out, _) = render(
            &fixture.ctx,
            egui::vec2(960.0, 3000.0),
            &view(rows),
            None,
            vec![],
        );
        let frame = c::capture(&fixture.ctx);
        assert_eq!(
            frame.points.len(),
            expected_points,
            "visible fixture: {rows:?}"
        );
        if rows.len() < 2 || rows == [8, 4] {
            assert!(frame.links.is_empty());
        }
        if rows.is_empty() {
            assert!(text_of(&out).contains("0件") || text_of(&out).contains("該当"));
        }
        assert!(frame
            .points
            .iter()
            .all(|p| p.position.is_finite() && p.value.is_finite()));
        assert!(frame
            .axes
            .iter()
            .all(|a| a.rect.is_finite() && a.y_min < a.y_max));
    }
}

fn assert_ink_center(
    output: &egui::FullOutput,
    control: &b::Control,
    screen: egui::Rect,
    tolerance: f32,
) {
    fn visit(
        shape: &egui::Shape,
        clip: egui::Rect,
        control: &b::Control,
        screen: egui::Rect,
        tolerance: f32,
    ) -> usize {
        match shape {
            egui::Shape::Text(text) => {
                let ink = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                if !ink.is_positive() || !control.rect.contains(ink.center()) {
                    return 0;
                }
                assert!(
                    screen
                        .intersect(clip)
                        .intersect(control.clip_rect)
                        .contains_rect(ink),
                    "painted glyph was clipped: {}",
                    text.galley.text()
                );
                assert!(control.rect.contains_rect(ink));
                assert!((ink.center().x - control.rect.center().x).abs() <= tolerance);
                assert!((ink.center().y - control.rect.center().y).abs() <= tolerance);
                1
            }
            egui::Shape::Vec(children) => children
                .iter()
                .map(|shape| visit(shape, clip, control, screen, tolerance))
                .sum(),
            _ => 0,
        }
    }
    let count: usize = output
        .shapes
        .iter()
        .map(|shape| visit(&shape.shape, shape.clip_rect, control, screen, tolerance))
        .sum();
    assert_eq!(
        count, 1,
        "focused comparison control must have one real painted centered label"
    );
}

fn key_pair(key: egui::Key, shift: bool) -> Vec<egui::Event> {
    [true, false]
        .map(|pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers {
                shift,
                ..Default::default()
            },
        })
        .into()
}

#[test]
fn b02_japanese_table_selection_remains_keyboard_reachable_at_all_supported_widths() {
    for (width, height, zoom) in [
        (640., 320., 1.),
        (640., 320., 1.35),
        (960., 460., 1.),
        (960., 460., 1.35),
        (1280., 750., 1.),
        (1280., 750., 1.35),
    ] {
        let fixture = render_fixture();
        let view = view(&SERIES);
        let ctx = &fixture.ctx;
        ctx.set_zoom_factor(zoom);
        let size = egui::vec2(width, height);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        render(ctx, size, &view, None, vec![]);
        assert!((ctx.zoom_factor() - zoom).abs() < 0.005);
        for (target, key, backwards) in [(4, egui::Key::Enter, false), (2, egui::Key::Space, true)]
        {
            let mut accepted = None;
            for _ in 0..160 {
                for event in key_pair(egui::Key::Tab, backwards) {
                    let (_, acted) = render(ctx, size, &view, None, vec![event]);
                    assert!(
                        acted.is_none(),
                        "Tab changed trial selection without activation"
                    );
                }
                let (output, _) = render(ctx, size, &view, None, vec![]);
                if let Some(control) = b::controls(ctx).into_iter().find(|c| {
                    c.key == "history-compare-row"
                        && c.trial == Some(id(target))
                        && c.focused
                        && c.enabled
                }) {
                    let clip = control.clip_rect.intersect(screen);
                    assert!(
                        clip.contains_rect(control.rect),
                        "focused row not fully visible at {size:?} / {zoom}: target={target}, row={:?}, ui_clip={:?}, effective_clip={clip:?}, focus={:?}",
                        control.rect, control.clip_rect, ctx.memory(|memory| memory.focused())
                    );
                    assert_eq!(control.run, Some(run(target)));
                    assert_ink_center(&output, &control, screen, 1.0 / ctx.pixels_per_point());
                    for event in key_pair(key, false) {
                        let (_, action) = render(ctx, size, &view, None, vec![event]);
                        if action.is_some() {
                            assert!(accepted.replace(action.unwrap()).is_none());
                        }
                    }
                    break;
                }
            }
            assert!(
                matches!(accepted, Some(Action::Open(actual)) if actual == id(target)),
                "real keyboard activation selected the wrong comparison trial"
            );
        }
        for control in b::controls(ctx)
            .into_iter()
            .filter(|c| c.rect.intersects(c.clip_rect))
        {
            assert!(control.rect.is_finite() && control.rect.right() <= screen.right() + 0.5);
        }
    }
}

fn click_point(
    ctx: &egui::Context,
    size: egui::Vec2,
    view: &HistoryViewModel,
    pos: egui::Pos2,
) -> Option<Action> {
    render(ctx, size, view, None, vec![egui::Event::PointerMoved(pos)]);
    let mut returned = None;
    for pressed in [true, false] {
        let (_, action) = render(
            ctx,
            size,
            view,
            None,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        if let Some(action) = action {
            assert!(returned.replace(action).is_none());
        }
    }
    returned
}

fn assert_graph_selects_matching_table_page(ctx: &egui::Context, size: egui::Vec2) {
    let mut paged = view(&[]);
    let points: Vec<_> = (21..=37).map(id).collect();
    paged.rows = (21..=37)
        .map(|n| {
            let ordinal = n - 21;
            let row = row(
                n,
                u64::from(ordinal + 1),
                at(MIDNIGHT + i64::from(ordinal) * 3_600_000, 540),
                Some(values(
                    Finite(200.0 + f64::from(ordinal)),
                    Finite(-12.5),
                    1.2,
                    0.45,
                    0.375,
                )),
                vec![],
            );
            (row.target.id.clone(), row)
        })
        .collect();
    paged.selected = (21..=37).map(|n| (id(n), Some(run(n)))).collect();
    paged.practice_order = points.clone();
    paged.reference_order.clear();
    paged.points = points.clone();
    paged.visible_practice = points.clone();
    paged.visible_points = points;
    paged.selection = Selection {
        first: Some(id(21)),
        previous: Some(id(36)),
        current: Some(id(37)),
    };
    paged.outside_period = Selection::default();
    paged.excluded_count = 0;
    paged.reason_counts.clear();
    paged.totals = HistoryCounts {
        practice: 17,
        reference: 0,
        points: 17,
    };
    let basis = paged.baseline.as_mut().unwrap();
    basis.trial = id(21);
    basis.run = run(21);
    paged.display_generation += 1;

    let (first, _) = render(ctx, size, &paged, None, vec![]);
    assert!(text_of(&first).contains("1 / 2"));
    let frame = c::capture(ctx);
    assert_eq!(
        frame
            .points
            .iter()
            .filter(|p| p.metric == Metric::F0)
            .count(),
        17
    );
    assert!(!frame.cells.iter().any(|cell| cell.trial == id(37)));
    let last = frame
        .points
        .iter()
        .find(|p| p.metric == Metric::F0 && p.trial == id(37))
        .unwrap();
    assert_eq!((&last.run, last.value), (&run(37), 216.0));
    assert!(first
        .shapes
        .iter()
        .any(|shape| shape.clip_rect.contains(last.position)
            && contains_dot(&shape.shape, last.position)));
    assert!(
        matches!(click_point(ctx, size, &paged, last.position), Some(Action::Open(trial)) if trial == id(37))
    );

    let (selected, _) = render(ctx, size, &paged, None, vec![]);
    let text = text_of(&selected);
    assert!(text.contains("2 / 2"));
    assert!(text.contains(run(37).as_str()) && text.contains("216.00 Hz"));
    let table = c::capture(ctx);
    assert_eq!(table.cells.len(), 8);
    assert!(table
        .cells
        .iter()
        .all(|cell| cell.surface == Surface::Table && cell.trial == id(37) && cell.run == run(37)));
    assert!(table
        .cells
        .iter()
        .any(|cell| cell.metric == Metric::F0 && cell.value == Finite(216.0)));
    let control = b::controls(ctx)
        .into_iter()
        .find(|control| control.key == "history-compare-row" && control.trial == Some(id(37)))
        .expect("last graph point must reveal its actual table row");
    assert_eq!(control.run, Some(run(37)));
    assert!(control.enabled && control.clip_rect.contains_rect(control.rect));
}

#[test]
fn b02_pointer_selects_unique_point_and_overlapping_candidates_keep_both_trial_ids() {
    let fixture = render_fixture();
    let ctx = &fixture.ctx;
    let size = egui::vec2(1280., 3600.);
    let view = view(&SERIES);
    render(ctx, size, &view, None, vec![]);
    let frame = c::capture(ctx);
    let find_point = |target| {
        frame
            .points
            .iter()
            .find(|p| p.metric == Metric::F0 && p.trial == id(target))
            .unwrap()
    };
    let target = find_point(8);
    assert!(target.hit_rect.contains(target.position));
    assert!(
        matches!(click_point(ctx, size, &view, target.position), Some(Action::Open(actual)) if actual == id(8))
    );
    let overlap = find_point(4).position;
    assert_eq!(overlap, find_point(2).position);
    let _ = click_point(ctx, size, &view, overlap);
    for target in [4, 2] {
        let candidate = b::controls(ctx)
            .into_iter()
            .find(|c| c.key == "history-compare-candidate" && c.trial == Some(id(target)))
            .expect("both trials must be named selectable candidates for the same visual point");
        assert_eq!(candidate.run, Some(run(target)));
        assert!(candidate.enabled && candidate.clip_rect.contains_rect(candidate.rect));
        let action = click_point(ctx, size, &view, candidate.rect.center());
        assert!(matches!(action, Some(Action::Open(actual)) if actual == id(target)));
        let _ = click_point(ctx, size, &view, overlap);
    }
    assert_graph_selects_matching_table_page(ctx, size);
}
