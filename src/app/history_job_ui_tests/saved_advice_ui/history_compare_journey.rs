//! Independent stage 4–5 acceptance through one isolated application and storage.
use super::*;
use crate::app::{
    audio_history_compare_ui::test_support as c,
    audio_history_ui::test_support as b,
    backup_ui::RestoreRuntimeDecision as Decision,
    history_playback::{observe_next_history_wav, HistoryPlaybackTestHooks},
};
use acoustic_analysis::{
    AnalysisProfile, AnalysisReport, AnalysisStatus, EngineIdentity, Measures, PitchMeasure,
    SampleValue, TimedValue,
};
use wordweave5::audio_history::{
    jobs::{DraftMetadata, SaveDraft},
    *,
};
use wordweave5::store::{HistoryCommitOutcome, ProgressHistoryHead};

const AT: i64 = 1_797_346_800_000;
const EXAMPLE: &str = "The sun is ___.";
const RATE: u32 = 16_000;
const FRAMES: u32 = 19_200;

fn stamp(ms: i64) -> RecordedAt {
    RecordedAt {
        utc_millis: ms,
        offset_minutes: 540,
    }
}

fn hash(bytes: &[u8]) -> Sha256 {
    Sha256::parse(&wordweave5::assets::sha256(bytes).unwrap()).unwrap()
}

fn tone(hz: f64) -> Vec<u8> {
    let mut bytes = wire_fixture::wav(1, RATE, FRAMES as usize);
    assert_eq!(&bytes[36..40], b"data");
    assert_eq!(bytes.len(), 44 + 2 * FRAMES as usize);
    for (i, sample) in bytes[44..].chunks_exact_mut(2).enumerate() {
        let phase = std::f64::consts::TAU * hz * i as f64 / f64::from(RATE);
        sample.copy_from_slice(&((4096.0 * phase.sin()).round() as i16).to_le_bytes());
    }
    bytes
}

fn load(f: &Fixture, trial: &TrialId) -> SavedTrial {
    HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(trial)
        .unwrap()
}

#[derive(Debug, PartialEq, Eq)]
struct SavedFiles {
    files: BTreeMap<PathBuf, Vec<u8>>,
    lock_metadata: (u64, u32),
}

fn saved_files(f: &Fixture) -> SavedFiles {
    use std::os::windows::fs::MetadataExt;

    fn read_files(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert_eq!(
                metadata.file_attributes() & 0x400,
                0,
                "unexpected reparse point in isolated fixture"
            );
            let relative = path.strip_prefix(root).unwrap();
            if metadata.is_dir() {
                read_files(root, &path, files);
            } else if relative != Path::new("app.lock") {
                files.insert(relative.into(), fs::read(&path).unwrap());
            }
        }
    }

    let root = f.root.join("data");
    let lock = fs::symlink_metadata(root.join("app.lock")).unwrap();
    assert!(lock.is_file());
    assert_eq!(lock.file_attributes() & 0x400, 0);
    assert_eq!(lock.len(), 0);
    let mut files = BTreeMap::new();
    read_files(&root, &root, &mut files);
    SavedFiles {
        files,
        lock_metadata: (lock.len(), lock.file_attributes()),
    }
}

fn save_record(f: &mut Fixture, bytes: &[u8], performed: Option<RecordedAt>) -> SavedTrial {
    let before = h::probe(&f.app);
    let mut capture = CaptureProfile {
        device: Some("合成マイク".into()),
        distance: Some("20 cm".into()),
        gain: Some("固定".into()),
        environment: Some("合成室".into()),
        confirmed_at: Some(stamp(AT)),
        version: hash(b"initial"),
    };
    capture.version = hash_capture(&capture).unwrap();
    let draft = SaveDraft::new(
        qwen_audio::AudioInput::parse(bytes.to_vec()).unwrap(),
        DraftMetadata {
            source: SourceTag {
                host: "wordweave5".into(),
                id: "stage5-journey-fixture".into(),
                version: "1".into(),
            },
            reference: wire_fixture::REFERENCE.into(),
            origin: Origin::CapturedWav,
            warnings: vec![CaptureWarning::PartialRecording],
            capture,
            claim: performed.map_or(PracticeClaim::Reference, |performed_at| {
                PracticeClaim::Practice {
                    performed_at,
                    self_speaker_confirmed_at: stamp(AT),
                    time_confirmed_at: stamp(AT),
                    duplicate_confirmed: false,
                }
            }),
        },
    )
    .unwrap();
    // Start at the real 4A job boundary with an already confirmed synthetic practice.
    // Existing 4A UI cases cover selected-file adoption; no injected result here.
    f.app.start_save(draft, performed.is_some()).unwrap();
    f.settle();
    let after = h::probe(&f.app);
    assert_eq!(
        after.analyses,
        before.analyses + usize::from(performed.is_some())
    );
    assert!(after.retained.is_none() && !after.worker);
    let trial = f
        .trials()
        .into_iter()
        .find(|t| t.original == bytes)
        .expect("FIXTURE durable original missing");
    assert_eq!(
        trial.runs.len(),
        usize::from(performed.is_some()),
        "stage 4 run count"
    );
    if performed.is_some() {
        assert!(
            trial.runs[0].2.is_some(),
            "actual worker must persist local measures"
        );
    }
    let saved = load(f, &TrialId::parse(&trial.id).unwrap());
    assert_eq!(saved.audio_hash(), &hash(bytes));
    posts(f, 0);
    saved
}

fn settle_browse(f: &mut Fixture) {
    f.wait(|f| browse_settled(f) && !h::probe(&f.app).worker);
}

fn control(
    f: &Fixture,
    key: &str,
    trial: Option<&TrialId>,
    run: Option<&RunId>,
) -> Option<b::Control> {
    let mut controls = b::controls(&f.ctx)
        .into_iter()
        .filter(|c| c.key == key && c.trial.as_ref() == trial && c.run.as_ref() == run);
    let result = controls.next();
    assert!(
        controls.next().is_none(),
        "ambiguous actual browser response {key}"
    );
    result
}

fn press(f: &mut Fixture, key: egui::Key, shift: bool) {
    for pressed in [true, false] {
        f.frame(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers {
                shift,
                ..Default::default()
            },
        }]);
    }
}

fn focus(
    f: &mut Fixture,
    key: &str,
    trial: Option<&TrialId>,
    run: Option<&RunId>,
    shift: bool,
) -> b::Control {
    for _ in 0..160 {
        f.frame(vec![]);
        if let Some(c) = control(f, key, trial, run)
            .filter(|c| c.focused && c.enabled && c.rect.intersects(c.clip_rect))
        {
            return c;
        }
        press(f, egui::Key::Tab, shift);
    }
    panic!(
        "real Tab navigation did not reach {key}: {}",
        f.diagnostics()
    );
}

fn choose_browser(
    f: &mut Fixture,
    key: &str,
    trial: Option<&TrialId>,
    run: Option<&RunId>,
    button: egui::Key,
) {
    focus(f, key, trial, run, false);
    press(f, button, false);
    f.frame(vec![]);
}

fn pointer(f: &mut Fixture, pos: egui::Pos2) {
    for pressed in [true, false] {
        f.frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
}

fn scroll(f: &mut Fixture, clip: egui::Rect, delta: f32) {
    f.frame(vec![
        egui::Event::PointerMoved(clip.center()),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, delta),
            modifiers: egui::Modifiers::NONE,
        },
    ]);
}

fn visible_browser(
    f: &mut Fixture,
    key: &str,
    trial: Option<&TrialId>,
    run: Option<&RunId>,
) -> b::Control {
    for _ in 0..100 {
        f.frame(vec![]);
        let c = control(f, key, trial, run)
            .unwrap_or_else(|| panic!("missing {key}: {}", f.diagnostics()));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        let clip = c.clip_rect.intersect(screen);
        if clip.contains_rect(c.rect) {
            return c;
        }
        scroll(
            f,
            clip,
            if c.rect.bottom() > clip.bottom() {
                -90.
            } else {
                90.
            },
        );
    }
    panic!("real scrolling did not expose {key}: {}", f.diagnostics());
}

fn click_browser(f: &mut Fixture, key: &str, trial: Option<&TrialId>, run: Option<&RunId>) {
    let c = visible_browser(f, key, trial, run);
    assert!(c.enabled, "disabled {key}: {}", f.diagnostics());
    pointer(f, c.rect.center());
    f.frame(vec![]);
}

fn open_trial(f: &mut Fixture, trial: &TrialId) {
    click_browser(f, "history-row", Some(trial), None);
    settle_browse(f);
    assert_eq!(b::browse(&f.app).detail.unwrap().target.id, *trial);
}

fn opened(f: &mut Fixture) {
    // The local Qwen detail toggle shares this control key with the permanent
    // history entry. The application's Qwen dialog must have been closed here.
    assert!(f.app.qwen_dialog.is_none());
    click(f, "history-show");
    settle_browse(f);
    assert!(
        control(f, "history-period-fold", None, None).is_some(),
        "permanent history body is open"
    );
}

fn find_painted_text(
    shape: &egui::Shape,
    clip: egui::Rect,
    matches: &impl Fn(&str) -> bool,
) -> Option<egui::Pos2> {
    match shape {
        egui::Shape::Text(painted) if matches(painted.galley.text()) => {
            let center = painted
                .galley
                .mesh_bounds
                .translate(painted.pos.to_vec2())
                .center();
            clip.contains(center).then_some(center)
        }
        egui::Shape::Vec(children) => children
            .iter()
            .find_map(|shape| find_painted_text(shape, clip, matches)),
        _ => None,
    }
}

fn browser_body(f: &Fixture) -> egui::Rect {
    b::controls(&f.ctx)
        .into_iter()
        .max_by(|a, b| a.clip_rect.area().total_cmp(&b.clip_rect.area()))
        .expect("actual browser responses in the modal body")
        .clip_rect
}

fn expose_text(f: &mut Fixture, text: &str) -> egui::FullOutput {
    for step in 0..120 {
        let output = f.frame_capture(vec![]);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        if output.shapes.iter().any(|s| {
            find_painted_text(&s.shape, s.clip_rect.intersect(screen), &|label| {
                label.contains(text)
            })
            .is_some()
        }) {
            return output;
        }
        let body = browser_body(f);
        scroll(f, body, if step < 45 { 220.0 } else { -160.0 });
    }
    panic!(
        "could not expose painted text {text:?}: {}",
        f.diagnostics()
    );
}

fn assert_visible_text(f: &mut Fixture, text: &str) {
    let _ = expose_text(f, text);
}

fn contains_rect_shape(shape: &egui::Shape, expected: egui::Rect) -> bool {
    match shape {
        egui::Shape::Rect(painted) => painted.rect == expected,
        egui::Shape::Vec(shapes) => shapes.iter().any(|s| contains_rect_shape(s, expected)),
        _ => false,
    }
}

fn assert_low_interval_display(f: &mut Fixture) {
    const FIRST: &str = "開始 0.20 秒　終了 0.45 秒";
    const SECOND: &str = "開始 0.65 秒　終了 0.85 秒";
    click_browser(f, "history-compare-low-intervals", None, None);
    assert_visible_text(f, FIRST);
    assert_visible_text(f, SECOND);
    for _ in 0..100 {
        let output = f.frame_capture(vec![]);
        let frame = c::capture(&f.ctx);
        let bars = &frame.track_intervals;
        assert_eq!(
            bars.iter()
                .map(|bar| (bar.start_seconds, bar.end_seconds))
                .collect::<Vec<_>>(),
            vec![(0.20, 0.45), (0.65, 0.85)]
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        let clip = browser_body(f).intersect(screen);
        if bars.iter().all(|bar| clip.contains_rect(bar.rect)) {
            let pixels_per_second = (bars[1].rect.left() - bars[0].rect.left()) / 0.45;
            assert!(pixels_per_second.is_finite() && pixels_per_second > 0.0);
            for (bar, expected_seconds) in bars.iter().zip([0.25, 0.20]) {
                assert!(bar.rect.is_finite() && bar.rect.is_positive());
                assert!((bar.rect.width() - pixels_per_second * expected_seconds).abs() <= 0.5);
                assert!(output
                    .shapes
                    .iter()
                    .any(|shape| shape.clip_rect.contains_rect(bar.rect)
                        && contains_rect_shape(&shape.shape, bar.rect)));
            }
            return;
        }
        scroll(
            f,
            clip,
            if bars[0].rect.bottom() > clip.bottom() {
                -80.0
            } else {
                80.0
            },
        );
    }
    panic!(
        "actual low-energy interval bars were never fully visible: {}",
        f.diagnostics()
    );
}

fn open_section(
    f: &mut Fixture,
    key: &str,
    trial: Option<&TrialId>,
    is_open: impl Fn(&Fixture) -> bool,
) {
    f.frame(vec![]);
    if !is_open(f) {
        click_browser(f, key, trial, None);
        f.wait(is_open);
    }
}

fn select_analysis(f: &mut Fixture, trial: &TrialId, run: &RunId) {
    open_section(f, "history-analysis-fold", Some(trial), |f| {
        control(f, "history-analysis-run", Some(trial), Some(run)).is_some()
    });
    click_browser(f, "history-analysis-run", Some(trial), Some(run));
    settle_browse(f);
    assert_eq!(
        b::browse(&f.app).detail.unwrap().analysis.as_ref(),
        Some(run)
    );
}

fn assert_detail_focus(f: &mut Fixture, trial: &TrialId, run: &RunId, activation: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        f.frame(vec![]);
        if browse_settled(f) && !h::probe(&f.app).worker {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no settled detail after {activation}; {}",
            browse_read_trace(f)
        );
        thread::yield_now();
    }
    let detail = b::browse(&f.app).detail.unwrap_or_else(|| {
        panic!(
            "no adopted detail after {activation}; {}",
            browse_read_trace(f)
        );
    });
    assert_eq!(
        (&detail.target.id, detail.analysis.as_ref()),
        (trial, Some(run)),
        "selection after {activation}; {}",
        browse_read_trace(f)
    );
    let section = control(f, "history-analysis-fold", Some(trial), None)
        .expect("selected detail has an analysis-version control");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
    assert!(
        section.focused,
        "focus must return to the selected trial's detail after {activation}"
    );
    assert!(
        section
            .clip_rect
            .intersect(screen)
            .contains_rect(section.rect),
        "focused detail must be fully visible after {activation}, control={section:?}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PointOnScreen {
    position: egui::Pos2,
    hit_rect: egui::Rect,
    paint_clip: Option<egui::Rect>,
    graph_rect: egui::Rect,
    graph_clip: egui::Rect,
}

fn browse_read_trace(f: &Fixture) -> String {
    let state = b::browse(&f.app);
    format!(
        "generation={}, requested={}, applied={:?}, outstanding={}, starts={}, joins={}, adoptions={}, detail={:?}",
        state.display_generation, state.requested_serial, state.applied_serial, state.outstanding,
        state.starts, state.joined_count, state.adoptions, state.detail,
    )
}

fn point_on_screen(
    f: &Fixture,
    output: &egui::FullOutput,
    trial: &TrialId,
    run: &RunId,
) -> Option<PointOnScreen> {
    fn paints_dot(shape: &egui::Shape, center: egui::Pos2) -> bool {
        match shape {
            egui::Shape::Circle(dot) => dot.center == center && dot.radius > 0.0,
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| paints_dot(s, center)),
            _ => false,
        }
    }
    let frame = c::capture(&f.ctx);
    let point = frame.points.iter().find(|point| {
        point.metric == c::Metric::F0 && &point.trial == trial && &point.run == run
    })?;
    let graph = frame
        .graph_responses
        .iter()
        .find(|graph| graph.metric == c::Metric::F0)?;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
    let paint_clip = output
        .shapes
        .iter()
        .filter(|shape| paints_dot(&shape.shape, point.position))
        .map(|shape| shape.clip_rect.intersect(screen))
        .max_by(|a, b| a.area().total_cmp(&b.area()));
    Some(PointOnScreen {
        position: point.position,
        hit_rect: point.hit_rect,
        paint_clip,
        graph_rect: graph.rect,
        graph_clip: graph.clip.intersect(screen),
    })
}

fn f0_response(f: &Fixture) -> Option<c::GraphResponse> {
    c::capture(&f.ctx)
        .graph_responses
        .into_iter()
        .find(|graph| graph.metric == c::Metric::F0)
}

fn click_f0_point(f: &mut Fixture, trial: &TrialId, run: &RunId) -> String {
    let mut previous = None;
    let mut last = None;
    let mut wheel_events = 0;
    let mut last_wheel = None;
    let mut next_events = Vec::new();
    for _ in 0..100 {
        let output = f.frame_capture(std::mem::take(&mut next_events));
        let point = point_on_screen(f, &output, trial, run).unwrap_or_else(|| {
            panic!(
                "adopted F0 point missing for {trial:?}/{run:?}; last={last:?}; {}",
                browse_read_trace(f)
            );
        });
        last = Some(point);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        let clip = browser_body(f).intersect(screen);
        if point
            .paint_clip
            .is_some_and(|paint_clip| paint_clip.contains_rect(point.hit_rect))
            && point
                .graph_rect
                .intersect(point.graph_clip)
                .contains_rect(point.hit_rect)
            && clip.contains_rect(point.hit_rect)
            && point.hit_rect.contains(point.position)
        {
            if previous != Some(point) {
                previous = Some(point);
                next_events.push(egui::Event::PointerMoved(point.position));
                continue;
            }
            let pos = point.position;
            let before = browse_read_trace(f);
            let before_response = f0_response(f);
            let requested_before = b::browse(&f.app).requested_serial;
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let pressed = f.frame_capture(vec![button(true)]);
            let during_press = point_on_screen(f, &pressed, trial, run);
            let press_response = f0_response(f);
            let press_pointer = f.ctx.input(|i| {
                (
                    i.pointer.interact_pos(),
                    i.pointer.button_pressed(egui::PointerButton::Primary),
                )
            });
            let released = f.frame_capture(vec![button(false)]);
            let during_release = point_on_screen(f, &released, trial, run);
            let release_response = f0_response(f);
            let release_pointer = f.ctx.input(|i| {
                (
                    i.pointer.interact_pos(),
                    i.pointer.button_released(egui::PointerButton::Primary),
                )
            });
            let after_release = browse_read_trace(f);
            let next = f.frame_capture(vec![]);
            let next_point = point_on_screen(f, &next, trial, run);
            let trace = format!(
                "F0 click on trial={trial:?}, run={run:?}, press/release position={pos:?}, settled={point:?} response={before_response:?}, press={during_press:?} response={press_response:?} input={press_pointer:?}, release={during_release:?} response={release_response:?} input={release_pointer:?}, next={next_point:?}, wheel_events={wheel_events}, last_wheel={last_wheel:?}; before [{before}]; release [{after_release}]; next [{}]",
                browse_read_trace(f)
            );
            assert!(
                b::browse(&f.app).requested_serial > requested_before,
                "graph click queued no new history request: {trace}"
            );
            return trace;
        }
        previous = None;
        let delta = if point.hit_rect.bottom() > clip.bottom() {
            Some(-90.0)
        } else if point.hit_rect.top() < clip.top() {
            Some(90.0)
        } else {
            None
        };
        if let Some(delta) = delta {
            wheel_events += 1;
            last_wheel = Some((clip.center(), delta, point.position));
            scroll(f, clip, delta);
        }
    }
    panic!("F0 point did not stabilize inside its actual clip for {trial:?}/{run:?}: last={last:?}, wheel_events={wheel_events}, last_wheel={last_wheel:?}; {}; {}", browse_read_trace(f), f.diagnostics());
}

fn assert_adopted_comparison_cells(f: &Fixture, trial: &TrialId, run: &RunId, f0: f64) {
    let frame = c::capture(&f.ctx);
    let cells = |surface| {
        frame
            .cells
            .iter()
            .filter(|cell| &cell.trial == trial && cell.surface == surface)
            .map(|cell| {
                assert_eq!(&cell.run, run);
                (cell.metric, (&cell.value, cell.unit, cell.text.as_str()))
            })
            .collect::<BTreeMap<_, _>>()
    };
    let table = cells(c::Surface::Table);
    let detail = cells(c::Surface::Selected);
    assert_eq!(table.len(), 8);
    assert_eq!(
        table, detail,
        "new table and selected detail must share all eight values"
    );
    let printed = format!("{f0:.2} Hz");
    assert_eq!(
        table[&c::Metric::F0],
        (&SampleValue::Finite(f0), "Hz", printed.as_str())
    );
}

fn change_analysis_while_rejecting_old_row(
    f: &mut Fixture,
    trial: &TrialId,
    old: &RunId,
    new: &RunId,
) {
    assert_adopted_comparison_cells(f, trial, old, 240.0);
    let old_position = visible_browser(f, "history-compare-row", Some(trial), Some(old))
        .rect
        .center();
    open_section(f, "history-analysis-fold", Some(trial), |f| {
        control(f, "history-analysis-run", Some(trial), Some(new)).is_some()
    });
    let pause = b::pause_after_read_before_join(&mut f.app);
    click_browser(f, "history-analysis-run", Some(trial), Some(new));
    f.wait(|_| pause.wait_until_notified(Duration::ZERO));
    let queued = b::browse(&f.app);
    assert!(queued.outstanding && queued.applied_serial != Some(queued.requested_serial));
    if let Some(stale) = control(f, "history-compare-row", Some(trial), Some(old)) {
        assert!(
            !stale.enabled,
            "the stale table row is actionable before adoption"
        );
        let stale = visible_browser(f, "history-compare-row", Some(trial), Some(old));
        assert!(!stale.enabled);
        pointer(f, stale.rect.center());
    } else {
        assert!(
            c::capture(&f.ctx)
                .cells
                .iter()
                .all(|cell| &cell.trial != trial || &cell.run != old),
            "hidden stale Response must not leave its old table or detail cells behind"
        );
        // A suppressed row has no Response to click. Probe its former screen
        // position when it remains in the modal without covering a live control.
        let controls = b::controls(&f.ctx);
        if browser_body(f).contains(old_position)
            && controls
                .iter()
                .all(|c| !c.enabled || !c.rect.intersect(c.clip_rect).contains(old_position))
            && u::controls(&f.ctx)
                .iter()
                .all(|c| !c.enabled || !c.rect.intersect(c.clip).contains(old_position))
        {
            pointer(f, old_position);
        }
    }
    f.frame(vec![]);
    let still_pending = b::browse(&f.app);
    assert!(still_pending.outstanding);
    assert_eq!(
        still_pending.requested_serial, queued.requested_serial,
        "stale table activation must never queue another selection"
    );
    assert_eq!(still_pending.adoptions, queued.adoptions);
    assert_eq!(still_pending.joined_count, queued.joined_count);
    assert!(control(f, "history-compare-row", Some(trial), Some(new)).is_none());
    pause.release();
    settle_browse(f);
    let detail = b::browse(&f.app)
        .detail
        .expect("new analysis detail adopted");
    assert_eq!(
        (&detail.target.id, detail.analysis.as_ref()),
        (trial, Some(new))
    );
    assert_adopted_comparison_cells(f, trial, new, 260.0);
    assert!(control(f, "history-compare-row", Some(trial), Some(old)).is_none());
}

fn edit_period(f: &mut Fixture, start: &str, end: &str) {
    open_section(f, "history-period-fold", None, |f| {
        control(f, "history-period-start", None, None).is_some()
    });
    for (key, value) in [
        ("history-period-start", start),
        ("history-period-end", end),
        ("history-period-offset", "+09:00"),
    ] {
        click_browser(f, key, None, None);
        for pressed in [true, false] {
            f.frame(vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers {
                    ctrl: true,
                    command: true,
                    ..Default::default()
                },
            }]);
        }
        f.frame(vec![egui::Event::Text(value.into())]);
    }
    click_browser(f, "history-period-apply", None, None);
    settle_browse(f);
}

fn play(f: &mut Fixture, key: &str, trial: Option<&TrialId>, audio: &[u8]) {
    let expected = hash(audio);
    let (sent, received) = mpsc::channel();
    let (ended_tx, ended_rx) = mpsc::channel();
    let case = media::c0_speaker_tests::Case::default();
    let probe = case.probe.clone();
    probe.set_snapshot_position(0.031);
    let events = probe.clone();
    f.app
        .observe_next_history_playback(HistoryPlaybackTestHooks {
            after_first_playback_snapshot: Some(Box::new(move || {
                let _ = ended_tx.send(events.emit_ended());
            })),
            ..Default::default()
        });
    observe_next_history_wav(&mut f.app, case, move |actual, rate| {
        let _ = sent.send((hash(actual), rate));
    });
    choose_browser(f, key, trial, None, egui::Key::Space);
    let mut delivered = None;
    let mut ended = None;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        f.frame(vec![]);
        if delivered.is_none() {
            delivered = received.try_recv().ok();
        }
        if ended.is_none() {
            ended = ended_rx.try_recv().ok();
        }
        if delivered.is_some() && ended.is_some() && !f.app.history_playback.busy() {
            break;
        }
        thread::yield_now();
    }
    assert_eq!(
        delivered,
        Some((expected, 1.0)),
        "the real playback backend received this trial's original WAV"
    );
    let calls = probe.calls();
    for call in ["play", "close", "drop"] {
        assert!(
            calls.contains(&call),
            "actual playback backend missed {call}"
        );
    }
    assert_eq!(
        ended,
        Some(true),
        "Ended must come from the actual player after its first playback snapshot"
    );
    assert!(
        !f.app.history_playback.busy(),
        "real playback/retirement join pending"
    );
}

fn save_only_retry(f: &mut Fixture, target: &SavedTrial, audio: &[u8]) {
    let before_records = local_records(f);
    let prepare_deadline = Instant::now() + Duration::from_secs(10);
    assert!(f.app.qwen_dialog.is_none() && browse_settled(f));
    click_browser(f, PREPARE, Some(target.trial_id()), None);
    f.wait_until(prepare_deadline, |f| {
        h::preview(&f.app).is_some() && !h::probe(&f.app).worker
    });
    f.frame(vec![]);
    assert!(f.text.contains("Alibaba Cloud"));
    assert!(f.text.contains(wire_fixture::REFERENCE));
    posts(f, 0);
    h::install(&mut f.app, None, Fault::TerminalSaveOnce);
    click(f, SEND);
    f.settle();
    posts(f, 1);
    f.wire.assert_request(0, wire_fixture::HOST, audio);
    let failed = h::probe(&f.app);
    let retained = failed
        .retained
        .as_ref()
        .expect("fixture: genuine terminal-save fault was consumed");
    let sending = advice(f, target);
    assert_eq!(sending.len(), 1);
    assert_eq!(sending[0].run.state, AdviceRunState::Sending);
    assert!(sending[0].result.is_none());

    click(f, "history-hide");
    f.frame(vec![]);
    opened(f);
    assert_visible_text(f, "Qwen評価は処理済み・結果未保存です。");
    let retry = visible(f, "history-retry-save");
    assert!(retry.enabled, "the actual save-only retry must be enabled");
    assert_eq!(h::probe(&f.app).retained.as_ref(), Some(retained));
    posts(f, 1);
    pointer(f, retry.rect.center());
    settle_browse(f);
    posts(f, 1);
    let after = h::probe(&f.app);
    assert_eq!(
        (after.analyses, after.decodes),
        (failed.analyses, failed.decodes)
    );
    assert!(after.retained.is_none());
    let terminal = advice(f, target);
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0].run.id.as_str(), retained.run);
    assert_eq!(terminal[0].run.state, AdviceRunState::Assessed);
    let saved_report = HistoryReader::new(f.app.storage.as_ref().unwrap())
        .read_original(terminal[0].run.result.as_ref().unwrap())
        .unwrap();
    assert_eq!(saved_report, retained.report);
    assert_eq!(local_records(f), before_records);
}

// Only the normal, no-Praat case needs these explicit, separately selected runs.
// The dedicated Praat gate does not call this helper.
fn append_known_version(f: &mut Fixture, trial: &TrialId, n: u32, hz: f64, pcm: &[u8]) -> RunId {
    let saved = load(f, trial);
    let id = RunId::parse(&format!("30000000-0000-4000-8000-{n:012x}")).unwrap();
    let report = AnalysisReport {
        schema_version: 1,
        metrics_version: "acoustic-metrics-v1".into(),
        library_version: "0.1.0".into(),
        sample_rate: RATE,
        channels: 1,
        input_frames: u64::from(FRAMES),
        profile: AnalysisProfile::v1(),
        pitch_engine: Some(EngineIdentity {
            name: "synthetic-pitch".into(),
            version: "1".into(),
            binary_sha256: Some(hash(b"synthetic-pitch-bin").as_str().into()),
            script_sha256: Some(hash(b"synthetic-pitch-script").as_str().into()),
        }),
        status: AnalysisStatus::Complete,
        measures: Measures {
            duration_seconds: 1.2,
            rms_dbfs: SampleValue::Finite(-21.0),
            rms_frames: (0..120)
                .map(|k| {
                    let start = k * 160;
                    TimedValue {
                        time_seconds: (start + (start + 400).min(FRAMES)) as f64 / 32_000.0,
                        value: SampleValue::Finite(
                            if (20..45).contains(&k) || (65..85).contains(&k) {
                                -48.0
                            } else {
                                -21.0
                            },
                        ),
                    }
                })
                .collect(),
            low_intervals: vec![
                acoustic_analysis::TimeInterval {
                    start_seconds: 0.20,
                    end_seconds: 0.45,
                },
                acoustic_analysis::TimeInterval {
                    start_seconds: 0.65,
                    end_seconds: 0.85,
                },
            ],
            low_total_seconds: 0.45,
            low_fraction: 0.375,
            pitch: PitchMeasure {
                frames: [0.031, 0.057, 0.094]
                    .map(|seconds| TimedValue {
                        time_seconds: seconds,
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
    };
    report
        .validate()
        .expect("fixture must satisfy the persisted report contract");
    let mut run = AnalysisRun {
        schema_version: 1,
        id: id.clone(),
        trial: trial.clone(),
        audio: saved.audio_hash().clone(),
        pcm: hash(pcm),
        decoder: DecoderIdentity {
            name: "synthetic-pcm".into(),
            version: "1".into(),
            binary_sha256: Some(hash(b"synthetic-decoder-bin")),
        },
        profile: AnalysisProfile::v1(),
        state: AnalysisRunState::Running,
        started_at: stamp(AT),
        ended_at: None,
        result: None,
        failure: None,
    };
    commit_run(f, saved, run.clone(), vec![], n * 2);
    let saved = load(f, trial);
    run.state = AnalysisRunState::Complete;
    run.ended_at = Some(stamp(AT + 100));
    let payload: Arc<[u8]> = serde_json::to_vec(&report).unwrap().into();
    run.result = Some(BlobRef {
        sha256: hash(&payload),
        bytes: payload.len() as u64,
    });
    commit_run(f, saved, run, vec![payload], n * 2 + 1);
    id
}

fn commit_run(
    f: &mut Fixture,
    saved: SavedTrial,
    run: AnalysisRun,
    payloads: Vec<Arc<[u8]>>,
    n: u32,
) {
    let request = FrozenHistoryRequest::new(
        HistoryMutation::AddAnalysisRun {
            target: saved.target().clone(),
            run,
        },
        payloads,
    )
    .unwrap();
    let operation = OperationId::parse(&format!("40000000-0000-4000-8000-{n:012x}")).unwrap();
    let storage = f.app.storage.as_mut().unwrap();
    let published = {
        let mut writer =
            HistoryWriter::new(storage, &ProgressHistoryHead, HistoryQuota::v1()).unwrap();
        let PrepareOutcome::Ready(prepared) = writer
            .prepare(operation, Some(saved.root()), &request)
            .unwrap()
        else {
            panic!("fixture operation must be fresh");
        };
        let PublishOutcome::Published(published) = writer.publish(&prepared).unwrap() else {
            panic!("fixture must publish");
        };
        published
    };
    let HistoryCommitOutcome::Committed(committed) =
        storage.commit_history(&published, None).unwrap()
    else {
        panic!("fixture commit was cancelled");
    };
    HistoryWriter::new(storage, &ProgressHistoryHead, HistoryQuota::v1())
        .unwrap()
        .finish(&committed)
        .unwrap();
    f.app.progress.audio_history = storage.read_progress().unwrap().audio_history;
}

fn journey(praat: Option<PathBuf>) {
    let mut f = fixture(
        Reply::Feedback(wire_fixture::ASSESSED),
        Some(EXAMPLE.into()),
    );
    // The constructor reconciles the deck in memory and leaves Progress dirty.
    // Commit that initial state through the normal app path before exercising
    // history. History writers persist only their own root.
    let initial_deck_versions = f.app.progress.deck_versions.clone();
    assert!(!initial_deck_versions.is_empty());
    let ordinary_saves = h::probe(&f.app).normal_saves;
    f.app.persist();
    assert_eq!(h::probe(&f.app).normal_saves, ordinary_saves + 1);
    assert!(!f.app.dirty && f.app.fatal.is_none());
    let startup_progress = f.app.storage.as_ref().unwrap().read_progress().unwrap();
    assert!(
        startup_progress.deck_versions == initial_deck_versions,
        "the ordinary startup save must persist the reconciled deck versions"
    );
    let dedicated = praat.is_some();
    assert!(
        u::selected_praat(&f.app).is_none(),
        "fixture must not inherit external execution settings"
    );
    if let Some(exe) = praat {
        u::praat_choice(&mut f.app, Some(exe)).unwrap();
    }
    let a_bytes = tone(200.0);
    let b_bytes = tone(240.0);
    let a = save_record(&mut f, &a_bytes, Some(stamp(AT)));
    let b = save_record(&mut f, &b_bytes, Some(stamp(AT + 86_400_000)));
    let reference = save_record(&mut f, &tone(180.0), None);
    let a_id = a.trial_id().clone();
    let b_id = b.trial_id().clone();
    let a_local = a.trial().analysis.keys().next().unwrap().clone();
    let b_local = b.trial().analysis.keys().next().unwrap().clone();
    let before_advice = local_records(&f);
    u::close_reading(&mut f.app).unwrap();
    f.frame(vec![]);
    opened(&mut f);
    open_trial(&mut f, &a_id);
    play(&mut f, "history-play-original", Some(&a_id), &a_bytes);
    click_browser(&mut f, "history-confirm-match", Some(&a_id), None);
    f.settle();
    settle_browse(&mut f);
    assert!(
        matches!(load(&f, &a_id).trial().match_evidence.as_slice(), [MatchEvidence::HumanConfirmed { audio, reference, .. }] if audio == a.audio_hash() && reference == a.reference_hash())
    );
    open_trial(&mut f, &b_id);
    save_only_retry(&mut f, &b, &b_bytes);
    open_trial(&mut f, &b_id);
    assert_visible_text(&mut f, wire_fixture::REFERENCE);
    assert_visible_text(&mut f, "途中までの録音です。");
    let advice_run = load(&f, &b_id)
        .trial()
        .advice
        .keys()
        .next()
        .unwrap()
        .clone();
    open_section(&mut f, "history-advice-fold", Some(&b_id), |f| {
        control(f, "history-advice-run", Some(&b_id), Some(&advice_run)).is_some()
    });
    assert_eq!(
        b::browse(&f.app).detail.unwrap().advice.as_ref(),
        Some(&advice_run)
    );
    assert_visible_text(&mut f, "語尾まで聞き取れる。");
    let (a_run, b_run, b_alternate) = if dedicated {
        (a_local.clone(), b_local.clone(), None)
    } else {
        let a_known = append_known_version(&mut f, &a_id, 1, 200.0, &a_bytes[44..]);
        let b_known = append_known_version(&mut f, &b_id, 2, 240.0, &b_bytes[44..]);
        let b_alternate = append_known_version(&mut f, &b_id, 3, 260.0, &b_bytes[44..]);
        settle_browse(&mut f);
        (a_known, b_known, Some(b_alternate))
    };
    open_trial(&mut f, &a_id);
    if !dedicated {
        select_analysis(&mut f, &a_id, &a_run);
    }
    click_browser(&mut f, "history-baseline", Some(&a_id), None);
    settle_browse(&mut f);
    open_trial(&mut f, &b_id);
    if !dedicated {
        select_analysis(&mut f, &b_id, &b_run);
    }
    click_browser(&mut f, "history-current", Some(&b_id), None);
    settle_browse(&mut f);
    let frame = c::capture(&f.ctx);
    let points = frame
        .points
        .iter()
        .filter(|p| p.metric == c::Metric::F0)
        .collect::<Vec<_>>();
    assert_eq!(
        points
            .iter()
            .map(|p| (&p.trial, &p.run, p.utc_millis))
            .collect::<Vec<_>>(),
        vec![(&a_id, &a_run, AT), (&b_id, &b_run, AT + 86_400_000)]
    );
    for (point, hz) in points.iter().zip([200.0, 240.0]) {
        let tolerance = if dedicated { 5.0 } else { 1e-10 };
        assert!(
            (point.value - hz).abs() < tolerance,
            "independent synthetic frequency: {hz} Hz"
        );
        assert!(frame
            .cells
            .iter()
            .any(|cell| cell.surface == c::Surface::Table
                && cell.metric == c::Metric::F0
                && cell.trial == point.trial
                && cell.run == point.run
                && cell.unit == "Hz"
                && cell.value == SampleValue::Finite(point.value)));
    }
    assert!(frame
        .links
        .iter()
        .any(|l| l.metric == c::Metric::F0 && l.from == a_id && l.to == b_id));
    assert!(!frame
        .cells
        .iter()
        .any(|cell| &cell.trial == reference.trial_id()));
    assert!(frame
        .cells
        .iter()
        .any(|cell| cell.surface == c::Surface::Selected
            && cell.metric == c::Metric::F0
            && cell.trial == b_id
            && cell.run == b_run
            && cell.value == SampleValue::Finite(points[1].value)));
    if !dedicated {
        assert_eq!(
            frame
                .track_points
                .iter()
                .filter(|p| p.track == c::Track::Pitch)
                .map(|p| (p.seconds, p.value))
                .collect::<Vec<_>>(),
            vec![(0.031, 240.0), (0.057, 240.0), (0.094, 240.0)]
        );
        let energy = frame
            .track_points
            .iter()
            .filter(|p| p.track == c::Track::Rms)
            .collect::<Vec<_>>();
        assert_eq!(energy.len(), 120);
        assert_eq!((energy[0].seconds, energy[0].value), (0.0125, -21.0));
        assert_eq!((energy[20].seconds, energy[20].value), (0.2125, -48.0));
        assert_eq!((energy[45].seconds, energy[45].value), (0.4625, -21.0));
        assert_eq!((energy[65].seconds, energy[65].value), (0.6625, -48.0));
        assert_eq!((energy[85].seconds, energy[85].value), (0.8625, -21.0));
        assert!(frame
            .track_points
            .iter()
            .all(|p| p.position.is_finite() && (0.0..=1.2).contains(&p.seconds)));
        assert_visible_text(&mut f, "録音先頭からの経過（秒）");
        assert_low_interval_display(&mut f);
    }
    assert!(
        !f.app.dirty,
        "the browsing comparison must begin with ordinary progress already saved"
    );
    let normal_saves_before_browsing = h::probe(&f.app).normal_saves;
    let before_browsing = local_records(&f);
    let files_before_browsing = saved_files(&f);
    if let Some(alternate) = &b_alternate {
        change_analysis_while_rejecting_old_row(&mut f, &b_id, &b_run, alternate);
        select_analysis(&mut f, &b_id, &b_run);
        assert_adopted_comparison_cells(&f, &b_id, &b_run, 240.0);
    }
    // Exercise the real comparison table -> browser dispatch, including the selected run key.
    choose_browser(
        &mut f,
        "history-compare-row",
        Some(&a_id),
        Some(&a_run),
        egui::Key::Space,
    );
    assert_detail_focus(&mut f, &a_id, &a_run, "comparison table Space");
    let graph_click = click_f0_point(&mut f, &b_id, &b_run);
    assert_detail_focus(&mut f, &b_id, &b_run, &graph_click);

    edit_period(&mut f, "2026-12-16", "2026-12-16");
    let period = c::capture(&f.ctx);
    assert_eq!(
        period
            .points
            .iter()
            .filter(|p| p.metric == c::Metric::F0)
            .map(|p| (&p.trial, p.utc_millis))
            .collect::<Vec<_>>(),
        vec![(&a_id, AT)]
    );
    assert!(period.links.is_empty());
    assert_visible_text(&mut f, "比較点　表示期間 1件 / 全期間 2件");
    click_browser(&mut f, "history-compare-row", Some(&a_id), Some(&a_run));
    assert_detail_focus(
        &mut f,
        &a_id,
        &a_run,
        "filtered comparison table pointer click",
    );
    assert_visible_text(&mut f, "今回を再生（期間外）");
    assert_visible_text(&mut f, "今回　2026-12-17 00:00:00 +09:00（期間外）");
    click_browser(&mut f, "history-open-current", Some(&b_id), Some(&b_run));
    settle_browse(&mut f);
    let outside = b::browse(&f.app)
        .detail
        .expect("out-of-period detail adopted");
    assert_eq!(
        (&outside.target.id, outside.analysis.as_ref()),
        (&b_id, Some(&b_run))
    );
    assert_visible_text(&mut f, "除外　1件（全期間）");
    assert_visible_text(&mut f, "参考音声　1件");
    play(&mut f, "history-play-current", None, &b_bytes);
    assert!(
        !control(&f, "history-play-stop", None, None)
            .expect("actual stop control")
            .enabled
    );

    edit_period(&mut f, "2026-12-18", "2026-12-18");
    let empty = c::capture(&f.ctx);
    assert!(empty.points.is_empty() && empty.links.is_empty());
    assert_visible_text(&mut f, "比較点　表示期間 0件 / 全期間 2件");
    assert_visible_text(&mut f, "除外　1件（全期間）");
    click_browser(&mut f, "history-period-reset", None, None);
    settle_browse(&mut f);
    assert_visible_text(&mut f, "比較点　表示期間 2件 / 全期間 2件");
    assert!(c::capture(&f.ctx)
        .links
        .iter()
        .any(|l| l.metric == c::Metric::F0 && l.from == a_id && l.to == b_id));
    if !dedicated {
        open_trial(&mut f, &a_id);
        select_analysis(&mut f, &a_id, &a_local);
        let changed = c::capture(&f.ctx);
        assert!(
            changed.links.is_empty(),
            "old cohort must lose its connection after selecting the unknown-engine version"
        );
        assert!(!changed
            .points
            .iter()
            .any(|p| p.trial == a_id && p.run == a_run));
        select_analysis(&mut f, &a_id, &a_run);
        click_browser(&mut f, "history-baseline", Some(&a_id), None);
        settle_browse(&mut f);
        open_trial(&mut f, &b_id);
        click_browser(&mut f, "history-current", Some(&b_id), None);
        settle_browse(&mut f);
    }
    play(&mut f, "history-play-first", None, &a_bytes);
    play(&mut f, "history-play-previous", None, &a_bytes);
    play(&mut f, "history-play-current", None, &b_bytes);
    posts(&f, 1);
    let trials = f.trials();
    assert_eq!(trials.len(), 3);
    for (id, run_id) in [(&a_id, &a_local), (&b_id, &b_local)] {
        let row = trials.iter().find(|t| t.id == id.as_str()).unwrap();
        let (_, _, bytes) = row
            .runs
            .iter()
            .find(|(run, _, _)| run == run_id.as_str())
            .unwrap();
        let original = before_advice
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record[0] == id.as_str())
            .unwrap();
        let old_run = original[3]
            .as_array()
            .unwrap()
            .iter()
            .find(|run| run[0] == run_id.as_str())
            .unwrap();
        assert_eq!(serde_json::to_value(bytes).unwrap(), old_run[2]);
    }
    assert!(
        matches!(f.app.observe_restore_runtime().decision(), Decision::Ready),
        "restore must be ready after the history reader and playback have joined"
    );
    assert_eq!(local_records(&f), before_browsing);
    let files_after_browsing = saved_files(&f);
    if files_after_browsing != files_before_browsing {
        let before = &files_before_browsing.files;
        let after = &files_after_browsing.files;
        let missing: Vec<_> = before
            .keys()
            .filter(|path| !after.contains_key(*path))
            .collect();
        let added: Vec<_> = after
            .keys()
            .filter(|path| !before.contains_key(*path))
            .collect();
        let changed: Vec<_> = before
            .iter()
            .filter_map(|(path, bytes)| {
                after
                    .get(path)
                    .filter(|actual| *actual != bytes)
                    .map(|_| path)
            })
            .collect();
        panic!(
            "browsing changed saved files: missing={missing:?}, added={added:?}, changed={changed:?}, lock before={:?}, after={:?}",
            files_before_browsing.lock_metadata, files_after_browsing.lock_metadata
        );
    }
    assert!(
        !f.app.dirty,
        "browsing must not leave ordinary progress unsaved"
    );
    assert_eq!(
        h::probe(&f.app).normal_saves,
        normal_saves_before_browsing,
        "browsing must not resave ordinary progress even with identical contents"
    );
    let browse = b::browse(&f.app);
    assert_eq!(browse.starts, browse.joined_count);
    assert_eq!(f.store.saves.load(Ordering::SeqCst), 0);
}

#[test]
fn journey_without_praat_preserves_real_local_run_and_replays_explicitly_selected_known_version() {
    journey(None);
}

#[test]
fn journey_early_unwind_releases_reader_then_removes_only_its_fixture() {
    #[derive(Debug, PartialEq, Eq)]
    struct DeliberatePanic;

    let mut root = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut fixture = fixture(Reply::Network, Some(EXAMPLE.into()));
        root = Some(fixture.root.clone());
        u::close_reading(&mut fixture.app).unwrap();
        fixture.frame(vec![]);
        // Declared after the fixture so dropping the sender frees the actual
        // reader before the fixture destructor needs to join it.
        let pause = b::pause_after_read_before_join(&mut fixture.app);
        click(&mut fixture, "history-show");
        fixture.wait(|_| pause.wait_until_notified(Duration::ZERO));
        assert!(b::browse(&fixture.app).outstanding);
        assert!(
            matches!(
                fixture.app.observe_restore_runtime().decision(),
                Decision::Blocked
            ),
            "the paused history reader must block restore before unwinding"
        );
        assert_eq!(fixture.wire.count(), 0);
        std::panic::panic_any(DeliberatePanic);
    }));
    let actual = result.expect_err("intentional early panic was not observed");
    assert_eq!(
        actual.downcast_ref::<DeliberatePanic>(),
        Some(&DeliberatePanic)
    );
    assert!(!root.expect("fixture created before panic").exists());
}

#[test]
#[ignore = "Dedicated local Praat gate: explicitly set WW_TEST_PRAAT_EXE and run --ignored; no search/download"]
fn journey_with_explicit_local_praat_keeps_the_same_analysis_run() {
    let exe = PathBuf::from(
        std::env::var_os("WW_TEST_PRAAT_EXE").expect("dedicated gate requires fixed Praat EXE"),
    );
    assert!(exe.is_absolute() && exe.is_file());
    journey(Some(exe));
}
