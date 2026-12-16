//! Independent 5A-U acceptance; synthetic local storage and device/transport boundaries.
use super::super::audio_history_ui::test_support as b;
use super::super::backup_ui::RestoreRuntimeDecision as Decision;
use super::super::history_playback::{observe_next_history_wav, HistoryPlaybackTestHooks};
use super::*;
use crate::media::c0_speaker_tests::{self as speaker_fixture, Case};
use wordweave5::audio_history::jobs::ConfirmationKind;
use wordweave5::audio_history::{
    jobs::{HistoryWorker, SavedTrial},
    *,
};

mod input {
    //! Pure synthetic inputs; no real recording or external fixture files.
    //! No production serializer, I/O, credentials, player or expected-value calculator.
    pub const EXAMPLE: &str = "Synthetic reading for history ___. FIXED-END-5AU";
    pub const START: i64 = 1_797_346_800_000;

    pub fn wav(tag: i16) -> Vec<u8> {
        assert!((1..=5).contains(&tag));
        let frames = 800_u32;
        let length = frames * 2;
        let mut bytes = Vec::with_capacity((44 + length) as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + length).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&8000_u32.to_le_bytes());
        bytes.extend_from_slice(&16000_u32.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&length.to_le_bytes());
        for n in 0..frames {
            let sample = if n % 2 == 0 { tag * 1000 } else { -tag * 1000 };
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }
}

fn click_rect(f: &mut Fixture, rect: egui::Rect) -> egui::FullOutput {
    assert!(rect.is_finite() && rect.is_positive());
    let pos = rect.center();
    f.frame(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    f.frame_capture(vec![egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }])
}

fn control(
    f: &Fixture,
    key: &str,
    trial: Option<&TrialId>,
    op: Option<&OperationId>,
) -> b::Control {
    let mut matches = observed_controls(f)
        .into_iter()
        .filter(|c| c.key == key && c.trial.as_ref() == trial && c.operation.as_ref() == op);
    let result = matches
        .next()
        .unwrap_or_else(|| panic!("missing actual control {key}; {}", f.text));
    assert!(matches.next().is_none(), "ambiguous real control: {key}");
    result
}

fn observed_controls(f: &Fixture) -> Vec<b::Control> {
    let mut controls = b::controls(&f.ctx);
    // These two existing controls belong to the original modal/entry adapter.
    // Preserve their actual Response identities, hit regions and enabled state.
    for c in u::controls(&f.ctx)
        .into_iter()
        .filter(|c| matches!(c.key, "history-show" | "history-hide"))
    {
        controls.push(b::Control {
            key: c.key,
            id: c.id,
            trial: None,
            run: None,
            operation: None,
            rect: c.rect,
            clip_rect: c.clip,
            enabled: c.enabled,
            focused: f.ctx.memory(|m| m.has_focus(c.id)),
        });
    }
    controls
}

fn click(
    f: &mut Fixture,
    key: &str,
    trial: Option<&TrialId>,
    op: Option<&OperationId>,
) -> egui::FullOutput {
    for _ in 0..80 {
        f.frame(vec![]);
        let c = control(f, key, trial, op);
        assert!(c.enabled, "disabled control: {key}; {}", f.text);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        if c.clip_rect.contains_rect(c.rect) && screen.contains_rect(c.rect) {
            return click_rect(f, c.rect);
        }
        let delta = if c.rect.bottom() > c.clip_rect.bottom() {
            -80.
        } else {
            80.
        };
        f.frame(vec![
            egui::Event::PointerMoved(c.clip_rect.center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., delta),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    panic!("real scrolling could not expose {key}");
}

fn tab(f: &mut Fixture, key: &str, trial: Option<&TrialId>, backwards: bool) {
    for _ in 0..100 {
        for pressed in [true, false] {
            f.frame(vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers {
                    shift: backwards,
                    ..Default::default()
                },
            }]);
        }
        if observed_controls(f).into_iter().any(|c| {
            c.key == key
                && c.trial.as_ref() == trial
                && c.enabled
                && c.focused
                && c.rect.intersects(c.clip_rect)
        }) {
            return;
        }
    }
    panic!("keyboard cannot reach {key}; {}", f.text);
}

fn edit(f: &mut Fixture, key: &str, trial: &TrialId, value: &str) {
    let _ = trial;
    click(f, key, None, None);
    let modifiers = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    for pressed in [true, false] {
        f.frame(vec![egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }]);
    }
    f.frame(vec![egui::Event::Text(value.into())]);
}

fn settled(f: &mut Fixture) {
    f.wait(|f| {
        let p = b::browse(&f.app);
        !p.outstanding && p.applied_serial == Some(p.requested_serial) && !h::probe(&f.app).worker
    });
}
fn wait_reader_notification(f: &mut Fixture, pause: &b::ReaderPause) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        f.frame(vec![]); // admission/spawn occurs on the next real UI update
        if pause.wait_until_notified(Duration::ZERO) {
            return;
        }
        let state = b::browse(&f.app);
        assert!(
            Instant::now() < deadline,
            "reader notification timed out: starts={} joins={} outstanding={} serial={}/{:?}; {}",
            state.starts,
            state.joined_count,
            state.outstanding,
            state.requested_serial,
            state.applied_serial,
            f.text
        );
        thread::yield_now();
    }
}

fn text_rects(shape: &egui::epaint::Shape, needle: &str, found: &mut Vec<egui::Rect>) {
    match shape {
        egui::epaint::Shape::Text(text) if text.galley.text().contains(needle) => {
            found.push(egui::Rect::from_min_size(text.pos, text.galley.size()));
        }
        egui::epaint::Shape::Vec(children) => {
            for child in children {
                text_rects(child, needle, found);
            }
        }
        _ => {}
    }
}
// Real painted text and actual wheel events. No UI state setters, fake labels,
// unbounded waits, or reliance on an offscreen galley's backing string.
fn visible_text(f: &mut Fixture, needle: &str) -> egui::Rect {
    let mut last = String::new();
    for step in 0..80 {
        let output = f.frame_capture(vec![]);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        let mut direction = None;
        let mut text_clip = None;
        for shape in &output.shapes {
            let mut rects = Vec::new();
            text_rects(&shape.shape, needle, &mut rects);
            for rect in rects {
                let clip = shape.clip_rect.intersect(screen);
                if clip.contains_rect(rect) {
                    return rect;
                }
                direction = Some(if rect.bottom() > clip.bottom() {
                    -80.
                } else {
                    80.
                });
                text_clip = Some(clip);
                last = format!("text_rect={rect:?} clip={clip:?}");
            }
        }
        let controls = observed_controls(f);
        let legacy = u::controls(&f.ctx);
        let pending_clip = legacy
            .iter()
            .find(|c| matches!(c.key, "history-duplicate-confirm" | "history-advice-send"))
            .map(|c| c.clip.intersect(screen));
        let anchor = text_clip
            .or(pending_clip)
            .or_else(|| {
                controls
                    .iter()
                    .find(|c| c.key == "history-fixed-reference")
                    .or_else(|| controls.iter().find(|c| c.key == "history-play-original"))
                    .or_else(|| controls.iter().find(|c| c.key == "history-list-reference"))
                    .or_else(|| controls.iter().find(|c| c.key == "history-reanalyze"))
                    .map(|c| c.clip_rect.intersect(screen))
            })
            .expect("visible text needs an actual history scroll region");
        let delta = direction.unwrap_or(if step < 40 { -80. } else { 80. });
        f.frame(vec![
            egui::Event::PointerMoved(anchor.center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., delta),
                modifiers: Default::default(),
            },
        ]);
    }
    panic!(
        "painted text not reachable: {needle}; {last}; controls={:?}; {}",
        observed_controls(f),
        f.text
    );
}
fn open_fold(f: &mut Fixture, label: &str, child_key: &str) {
    f.frame(vec![]);
    if observed_controls(f).iter().any(|c| c.key == child_key) {
        return;
    }
    let trial = b::browse(&f.app).detail.map(|d| d.target.id);
    let (key, scope) = match label {
        "期間" => ("history-period-fold", None),
        "解析版" => ("history-analysis-fold", trial.as_ref()),
        "助言の版" => ("history-advice-fold", trial.as_ref()),
        _ => panic!("unknown actual history fold {label}"),
    };
    click(f, key, scope, None);
    f.wait(|f| observed_controls(f).iter().any(|c| c.key == child_key));
}
fn select_run(f: &mut Fixture, key: &str, trial: &TrialId, run: &RunId) {
    for _ in 0..80 {
        f.frame(vec![]);
        let mut candidates = b::controls(&f.ctx).into_iter().filter(|c| {
            c.key == key && c.trial.as_ref() == Some(trial) && c.run.as_ref() == Some(run)
        });
        let c = candidates
            .next()
            .unwrap_or_else(|| panic!("missing version {key}/{trial:?}/{run:?}; {}", f.text));
        assert!(
            candidates.next().is_none(),
            "version control must be unique"
        );
        if !c.enabled {
            return;
        } // caller verifies the selected DetailKey after this
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        if c.clip_rect.contains_rect(c.rect) && screen.contains_rect(c.rect) {
            click_rect(f, c.rect);
            return;
        }
        let delta = if c.rect.bottom() > c.clip_rect.bottom() {
            -80.
        } else {
            80.
        };
        f.frame(vec![
            egui::Event::PointerMoved(c.clip_rect.intersect(screen).center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., delta),
                modifiers: Default::default(),
            },
        ]);
    }
    panic!("version not reachable by scrolling: {key}/{run:?}");
}
fn save_reference(f: &mut Fixture, tag: i16) -> SavedTrial {
    f.choose(&input::wav(tag));
    f.activate("history-save"); // existing real keyboard activation, not a state setter
    f.settle();
    let snapshot = HistoryReader::new(f.app.storage.as_ref().unwrap())
        .read_snapshot(f.app.progress.audio_history.as_ref());
    let trial = snapshot
        .trials
        .iter()
        .find(|t| {
            HistoryReader::new(f.app.storage.as_ref().unwrap())
                .read_original(&t.document.input.audio.original)
                .unwrap()
                == input::wav(tag)
        })
        .expect("FIXTURE saved original absent");
    let saved = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(&trial.document.id)
        .unwrap();
    assert_eq!(
        saved.trial().claim,
        PracticeClaim::Reference,
        "FIXTURE not an imported reference"
    );
    saved
}
fn base() -> (Fixture, SavedTrial) {
    let mut f = Fixture::with_reference(true, false, Some(input::EXAMPLE.into()));
    let saved = save_reference(&mut f, 1);
    u::close_reading(&mut f.app).unwrap();
    (f, saved)
}
fn open_detail(f: &mut Fixture, id: &TrialId) {
    click(f, "history-show", None, None);
    settled(f);
    if control(f, "history-list-reference", None, None).enabled {
        click(f, "history-list-reference", None, None);
    }
    // The release frame records the Response before dispatch changes the tab.
    // Observe its next real render, keeping the existing ten-second deadline.
    f.wait(|f| {
        observed_controls(f)
            .iter()
            .any(|c| c.key == "history-list-reference" && !c.enabled)
    });
    assert!(
        !control(f, "history-list-reference", None, None).enabled,
        "reference tab must be selected before selecting a reference trial"
    );
    click(f, "history-row", Some(id), None);
    settled(f);
    assert_eq!(&b::browse(&f.app).detail.unwrap().target.id, id);
}
#[derive(Debug, PartialEq, Eq)]
struct SavedFiles {
    bytes: BTreeMap<PathBuf, Vec<u8>>,
    // app.lock is an exclusively held coordination file, not readable content.
    // Keep its separate metadata evidence; do not fabricate a successful read.
    lock: (u64, u32),
}
fn snapshot(f: &Fixture) -> SavedFiles {
    snapshot_data(&f.root.join("data"))
}
fn snapshot_data(root: &Path) -> SavedFiles {
    use std::os::windows::fs::MetadataExt;
    fn visit(root: &Path, directory: &Path, bytes: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert!(!metadata.file_type().is_symlink());
            assert_eq!(
                metadata.file_attributes() & 0x400,
                0,
                "reparse point in fixture"
            );
            if metadata.is_dir() {
                visit(root, &path, bytes);
            } else {
                let relative = path.strip_prefix(root).unwrap();
                if relative == Path::new("app.lock") {
                    continue;
                }
                bytes.insert(
                    relative.into(),
                    fs::read(&path).unwrap_or_else(|error| {
                        panic!("saved fixture file unreadable: {}: {error}", path.display())
                    }),
                );
            }
        }
    }
    let lock = fs::symlink_metadata(root.join("app.lock")).unwrap();
    assert!(lock.is_file());
    assert_eq!(lock.file_attributes() & 0x400, 0);
    assert_eq!(
        lock.len(),
        0,
        "coordination lock is not an arbitrary unreadable saved file"
    );
    let mut bytes = BTreeMap::new();
    visit(&root, &root, &mut bytes);
    SavedFiles {
        bytes,
        lock: (lock.len(), lock.file_attributes()),
    }
}
fn closes(out: &egui::FullOutput) -> bool {
    out.viewport_output.values().any(|v| {
        v.commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Close))
    })
}

#[test]
fn u04_actual_reader_notifies_before_join_and_blocks_restore() {
    let (mut f, _) = base();
    let path = f.root.join("backup-u04");
    f.app.export_backup_to(&path).unwrap();
    let before = snapshot(&f);
    let loads = f.store.loads.load(Ordering::SeqCst);
    let start = b::browse(&f.app);
    let pause = b::pause_after_read_before_join(&mut f.app);
    click(&mut f, "history-show", None, None);
    wait_reader_notification(&mut f, &pause);
    assert!(matches!(
        f.app.observe_restore_runtime().decision(),
        Decision::Blocked
    ));
    assert_eq!(b::browse(&f.app).joined_count, start.joined_count);
    assert_eq!(b::browse(&f.app).adoptions, start.adoptions);
    assert!(f.app.prepare_restore_from(path).is_err());
    assert_eq!(snapshot(&f), before);
    click(&mut f, "history-hide", None, None);
    assert!(matches!(
        f.app.observe_restore_runtime().decision(),
        Decision::Blocked
    ));
    pause.release();
    f.wait(|f| !b::browse(&f.app).outstanding);
    let end = b::browse(&f.app);
    assert_eq!(end.joined_count, start.joined_count + 1);
    assert_eq!(end.adoptions, start.adoptions);
    assert_eq!(end.writer_acquisitions, start.writer_acquisitions);
    assert!(matches!(
        f.app.observe_restore_runtime().decision(),
        Decision::Ready
    ));
    assert_eq!(snapshot(&f), before);
    assert_eq!(f.store.loads.load(Ordering::SeqCst), loads);
    f.no_post();
}

struct Expired {
    operation: OperationId,
    target: TrialId,
    kind: ConfirmationKind,
    path: PathBuf,
    old_bytes: Vec<u8>,
    original: SavedTrial,
}
fn expired(practice: bool, publish: bool) -> (Fixture, Expired) {
    confirmation_fixture(practice, publish, true)
}
fn confirmation_fixture(practice: bool, publish: bool, advance: bool) -> (Fixture, Expired) {
    let mut f = Fixture::with_reference(true, false, Some(input::EXAMPLE.into()));
    let saved = save_reference(&mut f, 1);
    let at = RecordedAt {
        utc_millis: input::START,
        offset_minutes: 540,
    };
    let mutation = if practice {
        HistoryMutation::ConfirmPractice {
            target: saved.target().clone(),
            claim: PracticeClaim::Practice {
                performed_at: at,
                self_speaker_confirmed_at: at,
                time_confirmed_at: at,
                duplicate_confirmed: false,
            },
            duplicate: None,
        }
    } else {
        HistoryMutation::AddMatchEvidence {
            target: saved.target().clone(),
            evidence: MatchEvidence::HumanConfirmed {
                at,
                audio: saved.audio_hash().clone(),
                reference: saved.reference_hash().clone(),
            },
        }
    };
    let request = FrozenHistoryRequest::new(mutation, vec![]).unwrap();
    let operation = OperationId::parse("77777777-7777-4777-8777-000000000101").unwrap();
    {
        let mut writer = HistoryWriter::new(
            f.app.storage.as_mut().unwrap(),
            &wordweave5::store::ProgressHistoryHead,
            HistoryQuota::v1(),
        )
        .unwrap();
        let prepared = match writer
            .prepare(operation.clone(), Some(saved.root()), &request)
            .unwrap()
        {
            PrepareOutcome::Ready(p) => p,
            _ => panic!("FIXTURE must have pending genuine confirmation"),
        };
        if publish {
            assert!(matches!(
                writer.publish(&prepared).unwrap(),
                PublishOutcome::Published(_)
            ));
        }
    }
    let path = f.root.join(format!(
        "data/audio-history/recovery/{}.json",
        operation.as_str()
    ));
    let old_bytes = fs::read(&path).unwrap();
    if advance {
        let unrelated = save_reference(&mut f, 2); // real new root, unchanged target head
        assert_ne!(unrelated.root(), saved.root());
    }
    let latest = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(saved.trial_id())
        .unwrap();
    assert_eq!(latest.target(), saved.target());
    assert_eq!(fs::read(&path).unwrap(), old_bytes);
    u::close_reading(&mut f.app).unwrap();
    let e = Expired {
        operation,
        target: saved.trial_id().clone(),
        path,
        old_bytes,
        kind: if practice {
            ConfirmationKind::Practice
        } else {
            ConfirmationKind::Match
        },
        original: saved,
    };
    (f, e)
}
fn recovery(f: &mut Fixture, e: &Expired) {
    click(f, "history-show", None, None);
    settled(f);
    f.activate("history-recovery");
    f.settle();
    f.frame(vec![]);
    let rows = b::expired_rows(&f.app);
    let row = rows
        .iter()
        .find(|r| r.operation == e.operation)
        .expect("valid expired operation absent");
    assert_eq!(row.trial, e.target);
    assert_eq!(row.kind, e.kind);
    let page = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .recover_page(None)
        .unwrap();
    assert_eq!(
        page.candidates
            .iter()
            .find(|c| c.operation == e.operation)
            .unwrap()
            .state,
        RecoveryState::Conflict
    );
    assert!(!row.has_approval);
    assert_eq!(row.root, f.app.progress.audio_history);
}

#[test]
fn u06_expired_operation_preserves_target_kind_and_only_navigates() {
    for practice in [true, false] {
        for publish in [false, true] {
            let (mut f, e) = expired(practice, publish);
            recovery(&mut f, &e);
            let before = snapshot(&f);
            let counts = h::probe(&f.app);
            click(
                &mut f,
                "history-expired-confirmation-open",
                Some(&e.target),
                Some(&e.operation),
            );
            settled(&mut f);
            assert_eq!(
                b::browse(&f.app).detail.unwrap().target,
                e.original.target().clone()
            );
            visible_text(&mut f, if practice { "本人" } else { "例文" });
            assert_eq!(snapshot(&f), before);
            assert_eq!(h::probe(&f.app).analyses, counts.analyses);
            assert_eq!(h::probe(&f.app).decodes, counts.decodes);
            assert_eq!(fs::read(&e.path).unwrap(), e.old_bytes);
            f.no_post();
        }
    }
}

#[test]
fn u05_u06_fresh_practice_requires_both_checks_and_datetime_edit_invalidates_time() {
    let (mut f, e) = expired(true, true);
    recovery(&mut f, &e);
    click(
        &mut f,
        "history-expired-confirmation-open",
        Some(&e.target),
        Some(&e.operation),
    );
    settled(&mut f);
    let before = snapshot(&f);
    edit(&mut f, "history-practice-date", &e.target, "2026-12-16");
    edit(&mut f, "history-practice-clock", &e.target, "09:30:00");
    edit(&mut f, "history-practice-offset", &e.target, "+09:00");
    click(&mut f, "history-practice-speaker", Some(&e.target), None);
    assert!(!control(&f, "history-confirm-practice", Some(&e.target), None).enabled);
    click(&mut f, "history-practice-time", Some(&e.target), None);
    assert!(control(&f, "history-confirm-practice", Some(&e.target), None).enabled);
    edit(&mut f, "history-practice-clock", &e.target, "09:31:00");
    assert!(!control(&f, "history-confirm-practice", Some(&e.target), None).enabled);
    assert_eq!(snapshot(&f), before);
    click(&mut f, "history-practice-time", Some(&e.target), None);
    click(&mut f, "history-confirm-practice", Some(&e.target), None);
    f.settle();
    let now = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(&e.target)
        .unwrap();
    match now.trial().claim {
        PracticeClaim::Practice { performed_at, .. } => {
            assert_eq!(
                performed_at.utc_millis,
                input::START + (9 * 3600 + 31 * 60) * 1000
            );
            assert_eq!(performed_at.offset_minutes, 540);
        }
        _ => panic!("fresh practice confirmation not saved"),
    }
    assert_eq!(now.trial().input, e.original.trial().input);
    assert!(now.trial().match_evidence.is_empty());
    assert_eq!(fs::read(&e.path).unwrap(), e.old_bytes);
    f.no_post();
}

#[test]
fn u07_draft_exit_cancel_and_discard_use_actual_buttons() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    edit(
        &mut f,
        "history-practice-date",
        saved.trial_id(),
        "2026-12-16",
    );
    let before = snapshot(&f);
    assert!(matches!(
        f.app.observe_restore_runtime().decision(),
        Decision::Blocked
    ));
    let out = harness_tests::frame(&f.ctx, &mut f.app, true);
    assert!(!closes(&out));
    assert!(h::probe(&f.app).exit_confirmation);
    let mut exit_text = String::new();
    for shape in &out.shapes {
        harness_tests::shape_text(&shape.shape, &mut exit_text);
    }
    assert!(exit_text.contains("確認"));
    let out = click(&mut f, "history-exit-cancel", None, None);
    assert!(!closes(&out));
    assert_eq!(
        b::browse(&f.app).draft_target,
        Some(saved.trial_id().clone())
    );
    assert_eq!(snapshot(&f), before);
    assert!(!closes(&harness_tests::frame(&f.ctx, &mut f.app, true)));
    let mut out = click(&mut f, "history-exit-discard", None, None);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !closes(&out) {
        assert!(
            Instant::now() < deadline,
            "discard did not close after real collection"
        );
        out = f.frame_capture(vec![]);
        thread::yield_now();
    }
    assert!(!b::browse(&f.app).outstanding);
    assert_eq!(snapshot(&f), before);
    f.no_post();
}

#[test]
fn u07_restore_reservation_rejects_stale_pointer_release_and_same_root_invalidates() {
    let (mut f, saved) = base();
    let path = f.root.join("backup-u07");
    f.app.export_backup_to(&path).unwrap();
    open_detail(&mut f, saved.trial_id());
    let old = b::browse(&f.app);
    let before = snapshot(&f);
    let button = control(&f, "history-reanalyze", Some(saved.trial_id()), None);
    let pos = button.rect.intersect(button.clip_rect).center();
    f.frame(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        },
    ]);
    f.app.prepare_restore_from(path).unwrap(); // actual preview + reservation
    f.frame(vec![egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    }]);
    assert_eq!(h::probe(&f.app).analyses, 0);
    assert_eq!(snapshot(&f), before);
    let (apply, _) = f
        .ctx
        .data(|d| d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("backup-confirm-actions")))
        .expect("real backup actions absent");
    click_rect(&mut f, apply);
    assert!(f.app.backup_restore.is_none());
    let new = b::browse(&f.app);
    assert!(new.display_generation > old.display_generation);
    assert!(new.detail.is_none());
    assert_eq!(f.app.progress.audio_history, Some(saved.root().clone()));
    let restored = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(saved.trial_id())
        .unwrap();
    assert_eq!(restored.trial(), saved.trial());
    assert_eq!(h::probe(&f.app).analyses, 0);
    f.no_post();
}

#[test]
fn u09_tab_shift_tab_and_enter_keep_actual_focus_without_request_focus() {
    let (mut f, saved) = base();
    f.size = egui::vec2(640., 480.);
    f.zoom = 1.5;
    open_detail(&mut f, saved.trial_id());
    tab(&mut f, "history-reanalyze", Some(saved.trial_id()), false);
    tab(&mut f, "history-hide", None, true);
    let c = control(&f, "history-hide", None, None);
    assert_eq!(f.ctx.memory(|m| m.focused()), Some(c.id));
    for pressed in [true, false] {
        f.frame(vec![key_event(egui::Key::Enter, pressed, false)]);
    }
    f.wait(|f| !b::browse(&f.app).outstanding);
    let entry = control(&f, "history-show", None, None);
    assert_eq!(
        f.ctx.memory(|m| m.focused()),
        Some(entry.id),
        "close must restore actual entry focus; controls={:?}; {}",
        observed_controls(&f),
        f.text
    );
    f.no_post();
}

// Drop callbacks before parent Fixture joins workers even when an assertion fails.
struct HeldCallbacks(Arc<speaker_fixture::Probe>);
impl Drop for HeldCallbacks {
    fn drop(&mut self) {
        self.0.release_ended();
        self.0.release_failed();
    }
}
fn playback(f: &mut Fixture, bytes: Vec<u8>) -> (Arc<speaker_fixture::Probe>, mpsc::Receiver<()>) {
    let case = Case {
        retain: true,
        ..Default::default()
    };
    let probe = case.probe.clone();
    observe_next_history_wav(&mut f.app, case, move |actual, rate| {
        assert_eq!(actual, bytes.as_slice());
        assert_eq!(rate, 1.0);
    });
    probe.set_snapshot_position(0.0);
    let (sent, first_snapshot) = mpsc::channel();
    f.app
        .observe_next_history_playback(HistoryPlaybackTestHooks {
            after_first_playback_snapshot: Some(Box::new(move || {
                let _ = sent.send(());
            })),
            ..Default::default()
        });
    (probe, first_snapshot)
}

#[test]
fn u06_match_reconfirmation_requires_real_end_both_handlers_and_explicit_click() {
    let (mut f, e) = expired(false, true);
    recovery(&mut f, &e);
    click(
        &mut f,
        "history-expired-confirmation-open",
        Some(&e.target),
        Some(&e.operation),
    );
    settled(&mut f);
    let key = b::browse(&f.app).detail.unwrap();
    let before = snapshot(&f);
    let loads = f.store.loads.load(Ordering::SeqCst);
    assert!(!control(&f, "history-confirm-match", Some(&e.target), None).enabled);
    let (probe, first_snapshot) = playback(&mut f, input::wav(1));
    let _held = HeldCallbacks(probe.clone());
    click(&mut f, "history-play-original", Some(&e.target), None);
    f.wait(|_| probe.calls().contains(&"play"));
    first_snapshot
        .recv_timeout(Duration::from_secs(10))
        .expect("first real playback snapshot");
    assert!(probe.emit_ended());
    f.wait(|_| probe.calls().contains(&"drop"));
    probe.release_ended();
    f.frame(vec![]);
    assert!(f.app.history_heard_original_for(&key).is_none());
    assert!(!control(&f, "history-confirm-match", Some(&e.target), None).enabled);
    probe.release_failed();
    f.wait(|f| f.app.history_heard_original_for(&key).is_some());
    assert_eq!(snapshot(&f), before, "hearing is not explicit consent");
    click(&mut f, "history-confirm-match", Some(&e.target), None);
    f.settle();
    let now = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(&e.target)
        .unwrap();
    assert_eq!(now.trial().claim, PracticeClaim::Reference);
    assert_eq!(now.trial().input, e.original.trial().input);
    assert_eq!(now.trial().match_evidence.len(), 1);
    match &now.trial().match_evidence[0] {
        MatchEvidence::HumanConfirmed {
            audio, reference, ..
        } => {
            assert_eq!(audio, e.original.audio_hash());
            assert_eq!(reference, e.original.reference_hash());
        }
        _ => panic!("explicit human source missing"),
    }
    assert_eq!(fs::read(&e.path).unwrap(), e.old_bytes);
    assert_eq!(f.store.loads.load(Ordering::SeqCst), loads);
    f.no_post();
}

#[test]
fn u05_close_reopen_revokes_hearing_and_never_reconfirms_or_posts() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    let key = b::browse(&f.app).detail.unwrap();
    let before = snapshot(&f);
    let (probe, first_snapshot) = playback(&mut f, input::wav(1));
    let _held = HeldCallbacks(probe.clone());
    click(
        &mut f,
        "history-play-original",
        Some(saved.trial_id()),
        None,
    );
    f.wait(|_| probe.calls().contains(&"play"));
    first_snapshot
        .recv_timeout(Duration::from_secs(10))
        .expect("first real playback snapshot");
    assert!(probe.emit_ended());
    f.wait(|_| probe.calls().contains(&"drop"));
    probe.release_ended();
    probe.release_failed();
    f.wait(|f| f.app.history_heard_original_for(&key).is_some());
    click(&mut f, "history-hide", None, None);
    f.wait(|f| !b::browse(&f.app).outstanding);
    assert!(f.app.history_heard_original_for(&key).is_none());
    open_detail(&mut f, saved.trial_id());
    assert!(!control(&f, "history-confirm-match", Some(saved.trial_id()), None).enabled);
    assert_eq!(snapshot(&f), before);
    f.no_post();
}

#[test]
fn u02_missing_or_corrupt_original_preserves_fixed_text_row_and_disables_actions() {
    for corrupt in [false, true] {
        let (mut f, saved) = base();
        let path = f.root.join(format!(
            "data/audio-history/assets/{}.bin",
            saved.audio_hash().as_str()
        ));
        assert!(path.starts_with(&f.root) && path.is_file());
        if corrupt {
            fs::write(&path, b"synthetic wrong bytes").unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        let damaged = snapshot(&f);
        let loads = f.store.loads.load(Ordering::SeqCst);
        open_detail(&mut f, saved.trial_id());
        visible_text(&mut f, "FIXED-END-5AU");
        visible_text(&mut f, "原音");
        let rows = b::controls(&f.ctx)
            .into_iter()
            .filter(|c| c.key == "history-row")
            .filter_map(|c| c.trial)
            .collect::<Vec<_>>();
        assert_eq!(rows, vec![saved.trial_id().clone()]);
        for key in [
            "history-play-original",
            "history-reanalyze",
            "history-advice-prepare",
        ] {
            assert!(
                !control(&f, key, Some(saved.trial_id()), None).enabled,
                "damaged original must block {key}"
            );
        }
        assert_eq!(snapshot(&f), damaged);
        assert_eq!(f.store.loads.load(Ordering::SeqCst), loads);
        f.no_post();
    }
}

fn legacy_click(f: &mut Fixture, key: &str) {
    for _ in 0..80 {
        f.frame(vec![]);
        let c = f.control(key);
        assert!(c.enabled, "disabled legacy control {key}");
        if c.clip.contains_rect(c.rect) {
            click_rect(f, c.rect);
            return;
        }
        let delta = if c.rect.bottom() > c.clip.bottom() {
            -80.
        } else {
            80.
        };
        f.frame(vec![
            egui::Event::PointerMoved(c.clip.center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., delta),
                modifiers: Default::default(),
            },
        ]);
    }
    panic!("legacy control cannot be reached: {key}");
}

#[test]
fn u07_reanalysis_unsaved_close_retry_retains_run_without_analyzing_again() {
    fn stable_click_once(f: &mut Fixture, key: &str, confirming_exit: bool) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut previous = None;
        let mut last = String::new();
        for _ in 0..80 {
            assert!(Instant::now() < deadline, "button deadline: {key}; {last}");
            let frame = f.frame_capture(vec![]);
            assert!(!closes(&frame), "waiting for {key} must not close the app");
            let job = h::probe(&f.app);
            assert_eq!(
                job.exit_confirmation, confirming_exit,
                "wrong view before {key}"
            );
            let state = b::browse(&f.app);
            // Close cancels inflight reads. Their join is required, but their
            // deliberately unadopted serial must not be treated as a failure.
            let joined = !job.worker && !state.outstanding && state.joined_count == state.starts;
            let (id, rect, clip, enabled) = if confirming_exit {
                let c = control(f, key, None, None);
                (c.id, c.rect, c.clip_rect, c.enabled)
            } else {
                let c = f.control(key);
                (c.id, c.rect, c.clip, c.enabled)
            };
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
            let visible = rect.is_finite()
                && rect.is_positive()
                && clip.contains_rect(rect)
                && screen.contains_rect(rect);
            let current = (id, rect, clip);
            last = format!(
                "id={id:?} rect={rect:?} clip={clip:?} enabled={enabled} joined={joined} starts={} joins={} requested={} applied={:?}",
                state.starts, state.joined_count, state.requested_serial, state.applied_serial
            );
            assert!(enabled, "disabled real button: {key}; {last}");
            if joined && visible && previous == Some(current) {
                // Exactly one press/release; never retry a dropped click.
                let out = click_rect(f, rect);
                assert!(Instant::now() < deadline, "click deadline: {key}; {last}");
                return out;
            }
            previous = (joined && visible).then_some(current);
            if !visible {
                let delta = if rect.bottom() > clip.intersect(screen).bottom() {
                    -80.
                } else {
                    80.
                };
                f.frame(vec![
                    egui::Event::PointerMoved(clip.intersect(screen).center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., delta),
                        modifiers: Default::default(),
                    },
                ]);
            }
        }
        panic!("real button did not stabilize within 80 attempts: {key}; {last}");
    }

    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    h::install(&mut f.app, None, Fault::TerminalSaveOnce);
    click(&mut f, "history-reanalyze", Some(saved.trial_id()), None);
    f.settle();
    let before = h::probe(&f.app);
    let retained = before
        .retained
        .clone()
        .expect("FIXTURE result must be retained after save fault");
    assert_eq!(before.analyses, 1);
    assert_eq!(retained.trial, saved.trial_id().as_str());
    let out = harness_tests::frame(&f.ctx, &mut f.app, true);
    assert!(!closes(&out));
    assert!(h::probe(&f.app).exit_confirmation);
    let out = stable_click_once(&mut f, "history-exit-cancel", true);
    assert!(!closes(&out));
    assert!(
        !h::probe(&f.app).exit_confirmation,
        "one real cancel click must leave exit confirmation"
    );
    assert_eq!(h::probe(&f.app).retained, Some(retained.clone()));
    let out = stable_click_once(&mut f, "history-retry-save", false);
    assert!(!closes(&out));
    f.settle();
    let after = h::probe(&f.app);
    assert!(after.retained.is_none());
    assert_eq!(after.analyses, before.analyses);
    assert_eq!(after.decodes, before.decodes);
    let disk = f.trials();
    assert_eq!(disk.len(), 1);
    assert_eq!(disk[0].original, input::wav(1));
    assert_eq!(disk[0].runs.len(), 1);
    assert_eq!(disk[0].runs[0].0, retained.run);
    assert_eq!(disk[0].runs[0].2.as_ref(), Some(&retained.report));
    f.no_post();
}

#[test]
fn u08_fixed_history_confirmation_is_separate_from_send_and_save_retry_posts_once() {
    let mut f = Fixture::with_reply(true, false, None, Reply::Feedback(wire_fixture::ASSESSED));
    h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
    let saved = save_reference(&mut f, 1);
    u::close_reading(&mut f.app).unwrap();
    f.app.deck.clear(); // synthetic material disappears; fixed history remains authoritative
    open_detail(&mut f, saved.trial_id());
    visible_text(&mut f, wire_fixture::REFERENCE);
    click(
        &mut f,
        "history-advice-prepare",
        Some(saved.trial_id()),
        None,
    );
    f.wait(|f| h::preview(&f.app).is_some() && !h::probe(&f.app).worker);
    f.frame(vec![]);
    assert_eq!(f.wire.count(), 0);
    visible_text(&mut f, wire_fixture::REFERENCE);
    visible_text(&mut f, "Alibaba Cloud");
    h::install(&mut f.app, None, Fault::TerminalSaveOnce);
    legacy_click(&mut f, "history-advice-send");
    f.settle();
    assert_eq!(f.wire.count(), 1);
    f.wire.assert_request(0, wire_fixture::HOST, &input::wav(1));
    let retained = h::probe(&f.app);
    assert!(
        retained.retained.is_some(),
        "FIXTURE received result was not retained"
    );
    let loads = f.store.loads.load(Ordering::SeqCst);
    legacy_click(&mut f, "history-retry-save");
    f.settle();
    assert_eq!(f.wire.count(), 1);
    assert_eq!(f.store.loads.load(Ordering::SeqCst), loads);
    assert_eq!(h::probe(&f.app).analyses, retained.analyses);
    assert_eq!(h::probe(&f.app).decodes, retained.decodes);
    let now = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(saved.trial_id())
        .unwrap();
    assert_eq!(now.trial().input, saved.trial().input);
    assert_eq!(now.trial().advice.len(), 1);
    let reader = HistoryReader::new(f.app.storage.as_ref().unwrap());
    let run = now.trial().advice.keys().next().unwrap();
    let advice = reader.read_advice(now.trial(), run).unwrap();
    assert_eq!(advice.run.state, AdviceRunState::Assessed);
    assert!(advice.result.is_some());
    let run_id = advice.run.id.clone();
    let started = advice.run.started_at;
    let expected_time = chrono::DateTime::from_timestamp_millis(started.utc_millis)
        .unwrap()
        .with_timezone(
            &chrono::FixedOffset::east_opt(i32::from(started.offset_minutes) * 60).unwrap(),
        )
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string();
    drop(reader);
    f.release_owner();
    f.app = OwnedTestApp(Some(WordApp::new_with_storage(
        &f.ctx,
        wordweave5::store::Storage::at(f.root.join("data")),
    )));
    f.owner_released = false;
    u::install_open(&mut f.app, f.store.clone(), Ok(f.wire.clone()));
    h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
    let posts_before = f.wire.count();
    let loads_before = f.store.loads.load(Ordering::SeqCst);
    f.size = egui::vec2(1280., 2200.);
    open_detail(&mut f, saved.trial_id());
    open_fold(&mut f, "助言の版", "history-advice-run");
    select_run(&mut f, "history-advice-run", saved.trial_id(), &run_id);
    settled(&mut f);
    f.frame(vec![]);
    assert_eq!(
        b::browse(&f.app).detail.unwrap().advice,
        Some(run_id.clone())
    );
    for value in [
        run_id.as_str(),
        expected_time.as_str(),
        "Qwen",
        "qwen3.8-omni-flash",
        "未取得",
        "語尾まで聞き取れる。",
    ] {
        visible_text(&mut f, value);
    }
    assert_eq!(f.wire.count(), posts_before);
    assert_eq!(f.store.loads.load(Ordering::SeqCst), loads_before);
}

#[test]
fn u08_closing_prepared_confirmation_revokes_permission_without_post() {
    let mut f = Fixture::with_reply(true, false, None, Reply::Pending);
    h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
    let saved = save_reference(&mut f, 1);
    u::close_reading(&mut f.app).unwrap();
    open_detail(&mut f, saved.trial_id());
    click(
        &mut f,
        "history-advice-prepare",
        Some(saved.trial_id()),
        None,
    );
    f.wait(|f| h::preview(&f.app).is_some() && !h::probe(&f.app).worker);
    let old = h::preview(&f.app).unwrap().id;
    let bytes = snapshot(&f);
    legacy_click(&mut f, "history-advice-cancel");
    assert!(h::preview(&f.app).is_none());
    assert!(f.app.send_saved_advice(old, &saved).is_err()); // negative stale capability only
    assert_eq!(snapshot(&f), bytes);
    f.no_post();
}

#[test]
fn u05_failed_playback_cannot_enable_match_or_change_saved_input() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    let key = b::browse(&f.app).detail.unwrap();
    let before = snapshot(&f);
    let (probe, first_snapshot) = playback(&mut f, input::wav(1));
    let _held = HeldCallbacks(probe.clone());
    click(
        &mut f,
        "history-play-original",
        Some(saved.trial_id()),
        None,
    );
    f.wait(|_| probe.calls().contains(&"play"));
    first_snapshot
        .recv_timeout(Duration::from_secs(10))
        .expect("first actual snapshot");
    assert!(probe.emit_failed());
    f.wait(|_| probe.calls().contains(&"drop"));
    probe.release_ended();
    probe.release_failed();
    f.wait(|f| {
        f.app
            .restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert!(f.app.history_heard_original_for(&key).is_none());
    assert!(!control(&f, "history-confirm-match", Some(saved.trial_id()), None).enabled);
    assert_eq!(snapshot(&f), before);
    f.no_post();
}

#[test]
fn u01_empty_history_has_no_rows_or_implicit_detail() {
    let mut f = Fixture::new(false, false);
    u::close_reading(&mut f.app).unwrap();
    click(&mut f, "history-show", None, None);
    settled(&mut f);
    assert!(!b::controls(&f.ctx).iter().any(|c| c.key == "history-row"));
    assert!(b::browse(&f.app).detail.is_none());
    assert_eq!(f.wire.count(), 0);
    click(&mut f, "history-hide", None, None);
}

#[test]
fn u03_invalid_period_keeps_rows_and_empty_period_resets_without_writes() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    let rows = |f: &Fixture| {
        b::controls(&f.ctx)
            .into_iter()
            .filter(|c| c.key == "history-row")
            .filter_map(|c| c.trial)
            .collect::<Vec<_>>()
    };
    let expected = vec![saved.trial_id().clone()];
    assert_eq!(rows(&f), expected);
    let before = snapshot(&f);
    open_fold(&mut f, "期間", "history-period-start");
    edit(
        &mut f,
        "history-period-start",
        saved.trial_id(),
        "2000-02-30",
    );
    edit(&mut f, "history-period-end", saved.trial_id(), "2000-03-01");
    edit(&mut f, "history-period-offset", saved.trial_id(), "+09:00");
    // Invalid input must preserve the applied query whether Apply is disabled
    // or emits a validation error on click; no state injection is used.
    if control(&f, "history-period-apply", None, None).enabled {
        click(&mut f, "history-period-apply", None, None);
    }
    assert_eq!(rows(&f), expected);
    edit(
        &mut f,
        "history-period-start",
        saved.trial_id(),
        "2000-02-28",
    );
    assert_eq!(rows(&f), expected, "editing alone must not apply a period");
    click(&mut f, "history-period-apply", None, None);
    settled(&mut f);
    assert!(rows(&f).is_empty());
    visible_text(&mut f, "該当");
    click(&mut f, "history-period-reset", None, None);
    settled(&mut f);
    assert_eq!(rows(&f), expected);
    assert_eq!(snapshot(&f), before);
    f.no_post();
}

#[test]
fn u02_multiple_analysis_versions_require_explicit_run_and_keep_one_trial() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    click(&mut f, "history-reanalyze", Some(saved.trial_id()), None);
    f.settle();
    settled(&mut f);
    let first = RunId::parse(&f.trials()[0].runs[0].0).unwrap();
    click(&mut f, "history-reanalyze", Some(saved.trial_id()), None);
    f.settle();
    settled(&mut f);
    let disk = f.trials();
    assert_eq!(disk.len(), 1);
    assert_eq!(disk[0].runs.len(), 2);
    let first_bytes = disk[0]
        .runs
        .iter()
        .find(|r| r.0 == first.as_str())
        .unwrap()
        .2
        .clone();
    // Run IDs come from independent saved receipts, not from the selected DTO.
    open_fold(&mut f, "解析版", "history-analysis-run");
    select_run(&mut f, "history-analysis-run", saved.trial_id(), &first);
    settled(&mut f);
    assert_eq!(
        b::browse(&f.app).detail.unwrap().analysis,
        Some(first.clone())
    );
    assert_eq!(
        f.trials()[0]
            .runs
            .iter()
            .find(|r| r.0 == first.as_str())
            .unwrap()
            .2,
        first_bytes
    );
    assert_eq!(f.trials()[0].original, input::wav(1));
    f.no_post();
}

#[test]
fn u07_actual_exit_retry_saves_exact_result_before_close() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    h::install(&mut f.app, None, Fault::TerminalSaveOnce);
    click(&mut f, "history-reanalyze", Some(saved.trial_id()), None);
    f.settle();
    let before = h::probe(&f.app);
    let retained = before.retained.clone().expect("FIXTURE unsaved analysis");
    assert!(!closes(&harness_tests::frame(&f.ctx, &mut f.app, true)));
    let mut out = click(&mut f, "history-exit-retry", None, None);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !closes(&out) {
        assert!(
            Instant::now() < deadline,
            "actual exit retry did not finish"
        );
        out = f.frame_capture(vec![]);
        thread::yield_now();
    }
    let after = h::probe(&f.app);
    assert!(!after.worker && !after.writer_pending && after.retained.is_none());
    assert_eq!(after.analyses, before.analyses);
    assert_eq!(after.decodes, before.decodes);
    let trials = f.trials();
    assert_eq!(trials.len(), 1);
    assert_eq!(trials[0].runs.len(), 1);
    assert_eq!(trials[0].runs[0].0, retained.run);
    assert_eq!(trials[0].runs[0].2.as_ref(), Some(&retained.report));
    f.no_post();
}

#[test]
fn u06_same_root_pending_or_damaged_intent_cannot_be_reconfirmed_as_resolved() {
    for damaged in [false, true] {
        let (mut f, e) = confirmation_fixture(true, true, damaged);
        if damaged {
            fs::write(&e.path, b"{invalid synthetic intent").unwrap();
        }
        let before = snapshot(&f);
        open_detail(&mut f, &e.target);
        edit(&mut f, "history-practice-date", &e.target, "2026-12-16");
        edit(&mut f, "history-practice-clock", &e.target, "09:30:00");
        edit(&mut f, "history-practice-offset", &e.target, "+09:00");
        for key in [
            "history-practice-speaker",
            "history-practice-time",
            "history-confirm-practice",
        ] {
            f.frame(vec![]);
            let response = control(&f, key, Some(&e.target), None);
            // Disabled UI or dispatch rejection are both permitted; a real
            // pointer attempt must never turn a blocking intent into success.
            if response.enabled {
                click(&mut f, key, Some(&e.target), None);
            }
        }
        f.settle();
        assert_eq!(snapshot(&f), before);
        let current = HistoryReader::new(f.app.storage.as_ref().unwrap())
            .read_snapshot(f.app.progress.audio_history.as_ref());
        let trial = current
            .trials
            .iter()
            .find(|t| t.document.id == e.target)
            .unwrap();
        assert_eq!(trial.document.claim, PracticeClaim::Reference);
        assert!(trial.document.match_evidence.is_empty());
        assert!(!b::expired_rows(&f.app)
            .iter()
            .any(|r| r.operation == e.operation));
        f.no_post();
    }
}

fn externally_advance(f: &mut Fixture, template: &SavedTrial) {
    use wordweave5::audio_history::jobs::{DraftMetadata, PersistOutcome, SaveDraft};
    let input = &template.trial().input;
    let draft = SaveDraft::new(
        qwen_audio::AudioInput::parse(input::wav(3)).unwrap(),
        DraftMetadata {
            source: input.reference.source.clone().expect("synthetic source"),
            reference: input.reference.text.clone(),
            origin: Origin::Imported,
            warnings: vec![],
            capture: input.capture.clone(),
            claim: PracticeClaim::Reference,
        },
    )
    .unwrap();
    let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
    let attempt = worker.freeze(draft).unwrap();
    assert!(
        matches!(
            worker
                .persist(&attempt, &std::sync::atomic::AtomicBool::new(false))
                .outcome,
            PersistOutcome::Committed(_)
        ),
        "FIXTURE independent writer did not advance root"
    );
    // Model the application's external persisted-progress reload, not a fake DTO.
    f.app.progress = f.app.storage.as_ref().unwrap().read_progress().unwrap();
}

#[test]
fn u06_expired_pointer_release_after_root_replacement_does_not_use_old_guidance() {
    let (mut f, e) = expired(true, true);
    recovery(&mut f, &e);
    let old = b::browse(&f.app);
    let c = control(
        &f,
        "history-expired-confirmation-open",
        Some(&e.target),
        Some(&e.operation),
    );
    assert!(c.enabled && c.rect.intersects(c.clip_rect));
    let pos = c.rect.intersect(c.clip_rect).center();
    f.frame(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        },
    ]);
    externally_advance(&mut f, &e.original);
    let advanced = snapshot(&f);
    f.frame(vec![egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    }]);
    f.wait(|f| !b::browse(&f.app).outstanding);
    assert_ne!(f.app.progress.audio_history, old.root);
    assert!(
        b::browse(&f.app).detail.is_none(),
        "old guide must require a fresh selection"
    );
    assert_eq!(snapshot(&f), advanced);
    assert_eq!(fs::read(&e.path).unwrap(), e.old_bytes);
    f.no_post();
}

fn fill_practice_draft(f: &mut Fixture, trial: &TrialId) {
    edit(f, "history-practice-date", trial, "2026-12-16");
    edit(f, "history-practice-clock", trial, "09:31:27");
    edit(f, "history-practice-offset", trial, "+09:00");
}

// Dedicated negative fixture: no Qwen dialog/runtime/decoder is ever created.
// Intentional evidence loss is not repaired, and the ordinary fixture's !lost
// cleanup contract remains unchanged. Actual resources are checked separately.
struct ReaderLossFixture {
    ctx: egui::Context,
    app: Option<WordApp>,
    root: PathBuf,
    wire: Arc<Wire>,
    store: Arc<Store>,
    painted_text: String,
    loss_injected: bool,
    lease: HostFixtureLease,
}
impl ReaderLossFixture {
    fn new() -> Self {
        let lease = HostFixtureLease::acquire();
        let (ctx, mut app, root) = harness_tests::fixture();
        assert!(app.qwen_dialog.is_none());
        let store = Store::new(None);
        let wire = Wire::new(Reply::Network);
        u::install_open(&mut app, store.clone(), Ok(wire.clone()));
        Self {
            ctx,
            app: Some(app),
            root,
            wire,
            store,
            painted_text: String::new(),
            loss_injected: false,
            lease,
        }
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
        self.ctx.set_zoom_factor(1.0);
        let app = self.app.as_mut().unwrap();
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1120., 850.),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.update_ui(ctx),
        );
        self.painted_text.clear();
        for shape in &output.shapes {
            harness_tests::shape_text(&shape.shape, &mut self.painted_text);
        }
    }
    fn click(&mut self, key: &str) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1120., 850.));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut previous = None;
        let mut ready = None;
        // Use the same 80-frame click bound and ten-second wait ceiling as the
        // shared UI fixture; require two actual renders with stable geometry.
        for _ in 0..80 {
            self.frame(vec![]);
            let controls = u::controls(&self.ctx);
            let mut candidates = controls.iter().filter(|c| c.key == key);
            if let Some(c) = candidates.next() {
                assert!(
                    candidates.next().is_none(),
                    "ambiguous reader-only control {key}"
                );
                let current = (c.id, c.rect, c.clip, self.ctx.zoom_factor());
                if c.enabled
                    && c.rect.is_finite()
                    && c.rect.is_positive()
                    && c.clip.contains_rect(c.rect)
                    && screen.contains_rect(c.rect)
                {
                    if previous == Some(current) {
                        ready = Some(c.rect.center());
                        break;
                    }
                    previous = Some(current);
                } else {
                    previous = None;
                }
            } else {
                previous = None;
            }
            assert!(Instant::now() < deadline,
                "reader-only {key} layout timeout: zoom={} screen={screen:?} controls={controls:?}; {}",
                self.ctx.zoom_factor(), self.painted_text);
            thread::yield_now();
        }
        let pos = ready.unwrap_or_else(|| panic!(
            "reader-only {key} never became enabled and fully visible in stable layout: zoom={} screen={screen:?} controls={:?}; {}",
            self.ctx.zoom_factor(), u::controls(&self.ctx), self.painted_text));
        for pressed in [true, false] {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
    }
    fn no_external_owners(app: &WordApp, expected_loss: bool) {
        use super::super::backup_ui::{c0_audio_load_evidence_tests as loads, c0_evidence_tests};
        let evidence = &app.restore_runtime_evidence;
        // This direct borrow on the same UI thread also rejects a masked
        // snapshot try_borrow failure returning an empty owner projection.
        assert_eq!(loads::pending_count(evidence), 0);
        let observed = c0_evidence_tests::probe(evidence);
        assert!(app.qwen_dialog.is_none());
        assert_eq!(
            observed.lost, expected_loss,
            "coverage loss must match the explicit negative-fixture phase"
        );
        assert_eq!(
            observed.never_started, !expected_loss,
            "never_started includes !lost; intentional Unknown is not healthy NeverStarted"
        );
        assert!(
            observed.owners.is_empty(),
            "actual Qwen runtime owner records must remain absent in either phase"
        );
        assert_eq!(evidence.test_host_workers(), (0, expected_loss));
        assert!(evidence.history_playback_generation().is_none());
    }
}
impl Drop for ReaderLossFixture {
    fn drop(&mut self) {
        let already_panicking = thread::panicking();
        let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(app) = self.app.as_mut() {
                app.close_audio_history_browser();
                app.join_history_playback_fixture();
                h::shutdown_and_join(app);
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    app.poll_history_browse();
                    app.restore_runtime_evidence.collect_finished();
                    if !b::browse(app).outstanding
                        && app.restore_runtime_evidence.test_host_workers().0 == 0
                    {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "reader-only cleanup did not join in five seconds"
                    );
                    thread::yield_now();
                }
                Self::no_external_owners(app, self.loss_injected);
                let p = h::probe(app);
                assert!(
                    !p.worker && !p.writer_pending,
                    "actual history owner remains live"
                );
            }
            drop(self.app.take());
            assert!(self.root.is_absolute() && self.root.starts_with(std::env::temp_dir()));
            fs::remove_dir_all(&self.root)
        }));
        match cleanup {
            Ok(Ok(())) => self.lease.mark_clean(),
            Ok(Err(error)) if already_panicking => {
                eprintln!("reader-only cleanup failed: {error}; {:?}", self.root)
            }
            Err(_) if already_panicking => {
                eprintln!("reader-only cleanup panicked; shared lease remains unavailable")
            }
            Ok(Err(error)) => panic!("reader-only cleanup failed: {error}"),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

#[test]
fn u04_reader_owner_loss_remains_unknown_after_cancel_and_join() {
    let mut f = ReaderLossFixture::new();
    ReaderLossFixture::no_external_owners(f.app.as_ref().unwrap(), false);
    let backup = f.root.join("reader-loss-backup");
    f.app.as_ref().unwrap().export_backup_to(&backup).unwrap();
    let before = snapshot_data(&f.root.join("data"));
    let start = b::browse(f.app.as_ref().unwrap());
    let pause = b::pause_after_read_before_join(f.app.as_mut().unwrap());
    f.click("history-show");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        f.frame(vec![]);
        if pause.wait_until_notified(Duration::ZERO) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "real reader did not reach notification latch"
        );
        thread::yield_now();
    }
    ReaderLossFixture::no_external_owners(f.app.as_ref().unwrap(), false);
    h::corrupt(
        f.app.as_mut().unwrap(),
        super::super::history_jobs_tests::Corruption::Unregistered,
    );
    f.loss_injected = true;
    assert!(matches!(
        f.app.as_ref().unwrap().observe_restore_runtime().decision(),
        Decision::Unknown
    ));
    f.click("history-hide");
    pause.release();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        f.frame(vec![]);
        if !b::browse(f.app.as_ref().unwrap()).outstanding {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "reader did not join after cancellation"
        );
        thread::yield_now();
    }
    let app = f.app.as_mut().unwrap();
    let end = b::browse(app);
    assert_eq!(end.starts, start.starts + 1);
    assert_eq!(end.joined_count, start.joined_count + 1);
    assert_eq!(end.adoptions, start.adoptions);
    assert!(matches!(
        app.observe_restore_runtime().decision(),
        Decision::Unknown
    ));
    assert!(app.prepare_restore_from(backup).is_err());
    assert!(matches!(
        app.observe_restore_runtime().decision(),
        Decision::Unknown
    ));
    ReaderLossFixture::no_external_owners(app, true);
    assert_eq!(snapshot_data(&f.root.join("data")), before);
    assert_eq!(f.wire.count(), 0);
    assert_eq!(f.store.loads.load(Ordering::SeqCst), 0);
    assert_eq!(f.store.saves.load(Ordering::SeqCst), 0);
}
fn assert_practice_draft(f: &Fixture, trial: &TrialId) {
    let draft = b::confirmation_draft(&f.app).expect("unsaved practice draft must remain owned");
    assert_eq!(&draft.trial, trial);
    assert_eq!(draft.date, "2026-12-16");
    assert_eq!(draft.time, "09:31:27");
    assert_eq!(draft.offset, "+09:00");
}

#[test]
fn u_post1_match_save_preserves_same_trial_unsaved_practice_datetime() {
    let (mut f, saved) = base();
    open_detail(&mut f, saved.trial_id());
    fill_practice_draft(&mut f, saved.trial_id());
    click(
        &mut f,
        "history-practice-speaker",
        Some(saved.trial_id()),
        None,
    );
    click(
        &mut f,
        "history-practice-time",
        Some(saved.trial_id()),
        None,
    );
    assert_practice_draft(&f, saved.trial_id());
    let key = b::browse(&f.app).detail.unwrap();
    let (probe, first_snapshot) = playback(&mut f, input::wav(1));
    let _held = HeldCallbacks(probe.clone());
    click(
        &mut f,
        "history-play-original",
        Some(saved.trial_id()),
        None,
    );
    f.wait(|_| probe.calls().contains(&"play"));
    first_snapshot
        .recv_timeout(Duration::from_secs(10))
        .expect("real first snapshot");
    assert!(probe.emit_ended());
    f.wait(|_| probe.calls().contains(&"drop"));
    probe.release_ended();
    probe.release_failed();
    f.wait(|f| f.app.history_heard_original_for(&key).is_some());
    click(
        &mut f,
        "history-confirm-match",
        Some(saved.trial_id()),
        None,
    );
    f.settle();
    settled(&mut f);
    let now = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(saved.trial_id())
        .unwrap();
    assert_eq!(now.trial().claim, PracticeClaim::Reference);
    assert_eq!(now.trial().match_evidence.len(), 1);
    assert_eq!(now.trial().input, saved.trial().input);
    assert_practice_draft(&f, saved.trial_id());
    assert!(matches!(
        f.app.observe_restore_runtime().decision(),
        Decision::Blocked
    ));
    assert!(!closes(&harness_tests::frame(&f.ctx, &mut f.app, true)));
    click(&mut f, "history-exit-cancel", None, None);
    assert_practice_draft(&f, saved.trial_id());
    f.no_post();
}

fn backend_reference(f: &mut Fixture, template: &SavedTrial, tag: i16) -> SavedTrial {
    use wordweave5::audio_history::jobs::{DraftMetadata, PersistOutcome, SaveDraft};
    let frozen = &template.trial().input;
    let draft = SaveDraft::new(
        qwen_audio::AudioInput::parse(input::wav(tag)).unwrap(),
        DraftMetadata {
            source: frozen.reference.source.clone().unwrap(),
            reference: frozen.reference.text.clone(),
            origin: Origin::Imported,
            warnings: vec![],
            capture: frozen.capture.clone(),
            claim: PracticeClaim::Reference,
        },
    )
    .unwrap();
    let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
    let attempt = worker.freeze(draft).unwrap();
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let report = worker.persist(&attempt, &cancelled);
    let outcome = match report.outcome {
        PersistOutcome::NeedsDuplicateConfirmation(prompt) => {
            let at = RecordedAt {
                utc_millis: input::START,
                offset_minutes: 540,
            };
            let accepted = worker.confirm_duplicate(&attempt, &prompt, at).unwrap();
            worker.persist(&accepted, &cancelled).outcome
        }
        other => other,
    };
    let PersistOutcome::Committed(saved) = outcome else {
        panic!("FIXTURE reference not committed")
    };
    f.app.progress = f.app.storage.as_ref().unwrap().read_progress().unwrap();
    saved
}

#[test]
fn u_post2_exit_retry_of_other_trial_keeps_datetime_until_explicit_discard() {
    let (mut f, a) = base();
    let b_trial = backend_reference(&mut f, &a, 2);
    open_detail(&mut f, b_trial.trial_id());
    h::install(&mut f.app, None, Fault::TerminalSaveOnce);
    click(&mut f, "history-reanalyze", Some(b_trial.trial_id()), None);
    f.settle();
    let before = h::probe(&f.app);
    let retained = before
        .retained
        .clone()
        .expect("FIXTURE other result must be unsaved");
    assert_eq!(retained.trial, b_trial.trial_id().as_str());
    settled(&mut f); // actual root refresh must finish before a row can be selected
    click(&mut f, "history-row", Some(a.trial_id()), None);
    settled(&mut f);
    fill_practice_draft(&mut f, a.trial_id());
    assert_practice_draft(&f, a.trial_id());
    assert!(!closes(&harness_tests::frame(&f.ctx, &mut f.app, true)));
    let mut out = click(&mut f, "history-exit-retry", None, None);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            !closes(&out),
            "successful unrelated save must not discard practice input"
        );
        let state = h::probe(&f.app);
        if !state.worker && state.retained.is_none() && state.exit_confirmation {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "retry did not return to unsaved draft confirmation"
        );
        out = f.frame_capture(vec![]);
        thread::yield_now();
    }
    assert_practice_draft(&f, a.trial_id());
    let after = h::probe(&f.app);
    assert_eq!(after.analyses, before.analyses);
    assert_eq!(after.decodes, before.decodes);
    let trials = f.trials();
    let b_disk = trials
        .iter()
        .find(|t| t.id == b_trial.trial_id().as_str())
        .unwrap();
    assert_eq!(b_disk.runs.len(), 1);
    assert_eq!(b_disk.runs[0].0, retained.run);
    assert_eq!(b_disk.runs[0].2.as_ref(), Some(&retained.report));
    let mut out = click(&mut f, "history-exit-discard", None, None);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !closes(&out) {
        assert!(Instant::now() < deadline);
        out = f.frame_capture(vec![]);
        thread::yield_now();
    }
    let saved_a = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(a.trial_id())
        .unwrap();
    assert_eq!(saved_a.trial().claim, PracticeClaim::Reference);
    f.no_post();
}

fn restarted_duplicate_confirmation(approve: bool) {
    let (mut f, a) = base();
    let b_trial = backend_reference(&mut f, &a, 1);
    let c_trial = backend_reference(&mut f, &a, 1);
    let before = f.trials();
    assert_eq!(before.len(), 3);
    f.release_owner();
    f.app = OwnedTestApp(Some(WordApp::new_with_storage(
        &f.ctx,
        wordweave5::store::Storage::at(f.root.join("data")),
    )));
    f.owner_released = false;
    u::install_open(&mut f.app, f.store.clone(), Ok(f.wire.clone()));
    assert!(
        !b::has_local_submission(&f.app),
        "real restart must not inherit local input submission"
    );
    open_detail(&mut f, a.trial_id());
    fill_practice_draft(&mut f, a.trial_id());
    click(&mut f, "history-practice-speaker", Some(a.trial_id()), None);
    click(&mut f, "history-practice-time", Some(a.trial_id()), None);
    click(&mut f, "history-confirm-practice", Some(a.trial_id()), None);
    f.settle();
    f.frame(vec![]);
    assert_eq!(
        f.trials(),
        before,
        "duplicate prompt must not commit confirmation"
    );
    visible_text(&mut f, b_trial.trial_id().as_str());
    visible_text(&mut f, c_trial.trial_id().as_str());
    visible_text(&mut f, "この試行を練習として登録");
    assert!(!f.text.contains("別の試行として追加する"));
    assert!(!b::has_local_submission(&f.app));
    visible_text(&mut f, a.trial_id().as_str());
    visible_text(&mut f, "2026-12-16 09:31:27 +09:00");
    for c in b::controls(&f.ctx).into_iter().filter(|c| {
        matches!(
            c.key,
            "history-practice-date" | "history-practice-clock" | "history-practice-offset"
        )
    }) {
        assert!(!c.enabled, "pending confirmation time cannot be edited");
    }
    if approve {
        click(&mut f, "history-hide", None, None);
        click(&mut f, "history-show", None, None);
        f.frame(vec![]);
        visible_text(&mut f, a.trial_id().as_str());
        visible_text(&mut f, "2026-12-16 09:31:27 +09:00");
    }
    legacy_click(
        &mut f,
        if approve {
            "history-duplicate-confirm"
        } else {
            "history-duplicate-cancel"
        },
    );
    f.settle();
    let after = f.trials();
    assert_eq!(
        after.len(),
        3,
        "confirmation must never create another trial"
    );
    assert!(
        u::controls(&f.ctx)
            .iter()
            .all(|c| c.key != "history-duplicate-confirm"),
        "both decisions must leave the duplicate prompt"
    );
    for other in [&b_trial, &c_trial] {
        assert_eq!(
            after.iter().find(|t| t.id == other.trial_id().as_str()),
            before.iter().find(|t| t.id == other.trial_id().as_str())
        );
    }
    let current = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
        .unwrap()
        .load_saved(a.trial_id())
        .unwrap();
    if approve {
        assert!(matches!(
            current.trial().claim,
            PracticeClaim::Practice {
                duplicate_confirmed: true,
                ..
            }
        ));
        assert_eq!(current.trial().input, a.trial().input);
        assert!(current.trial().match_evidence.is_empty());
        if let PracticeClaim::Practice { performed_at, .. } = current.trial().claim {
            assert_eq!(
                performed_at.utc_millis,
                input::START + (9 * 3600 + 31 * 60 + 27) * 1000
            );
            assert_eq!(performed_at.offset_minutes, 540);
        }
        assert!(
            b::browse(&f.app).draft_target.is_none(),
            "saved confirmation must not leave invisible input"
        );
    } else {
        assert_eq!(after, before);
        assert_eq!(current.trial().claim, PracticeClaim::Reference);
    }
    f.no_post();
}
#[test]
fn u_post3_restarted_confirmation_duplicate_decline_preserves_all_trials() {
    restarted_duplicate_confirmation(false);
}
#[test]
fn u_post3_restarted_confirmation_duplicate_approval_updates_only_target() {
    restarted_duplicate_confirmation(true);
}

// AH-S6-01/02/03/09: real UI events and local persisted history, no live audio/API.
mod stage6_goal_tests {
    use super::*;

    fn goal_control(f: &Fixture, key: &str) -> (egui::Id, egui::Rect, egui::Rect, bool) {
        if let Some(c) = u::controls(&f.ctx).into_iter().find(|c| c.key == key) {
            (c.id, c.rect, c.clip, c.enabled)
        } else {
            let matches: Vec<_> = b::controls(&f.ctx)
                .into_iter()
                .filter(|c| c.key == key)
                .collect();
            assert_eq!(matches.len(), 1, "missing/ambiguous {key}: {}", f.text);
            let c = &matches[0];
            (c.id, c.rect, c.clip_rect, c.enabled)
        }
    }

    fn press(f: &mut Fixture, key: &str) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut previous = None;
        loop {
            f.frame(vec![]);
            let (id, rect, clip, enabled) = goal_control(f, key);
            assert!(enabled, "disabled {key}: {}", f.text);
            let browser = b::browse(&f.app);
            let joined = !h::probe(&f.app).worker
                && !browser.outstanding
                && browser.starts == browser.joined_count;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
            let visible = rect.is_positive()
                && rect.is_finite()
                && clip.contains_rect(rect)
                && screen.contains_rect(rect);
            if joined && visible && previous == Some((id, rect, clip)) {
                return click_rect(f, rect);
            }
            assert!(
                Instant::now() < deadline,
                "unstable control {key}: {}",
                f.text
            );
            previous = (joined && visible).then_some((id, rect, clip));
            if !visible {
                let delta = if rect.bottom() > clip.intersect(screen).bottom() {
                    -80.
                } else {
                    80.
                };
                f.frame(vec![
                    egui::Event::PointerMoved(clip.intersect(screen).center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., delta),
                        modifiers: Default::default(),
                    },
                ]);
            }
            thread::yield_now();
        }
    }

    fn enter_goal(f: &mut Fixture, text: &str) {
        press(f, "history-input-goal");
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
        f.frame(vec![egui::Event::Text(text.into())]);
        f.frame(vec![]);
    }

    fn preparation(f: &mut Fixture) {
        let entry = f.app.deck.first().unwrap().clone();
        f.app.open_qwen_reading(&entry);
        f.frame(vec![]);
    }

    fn save(f: &mut Fixture, tag: i16) -> SavedTrial {
        // Goal editing can start an estimate for the previous selection. The
        // actual file-selection handler refuses replacement while it is busy.
        f.settle();
        f.frame(vec![]);
        f.choose(&input::wav(tag));
        f.wait(|f| u::quota(&f.app).is_some() && f.control("history-save").enabled);
        press(f, "history-save");
        f.settle();
        let disk = f.trials();
        let item = disk
            .iter()
            .find(|t| t.original == input::wav(tag))
            .expect("actual save missing");
        HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
            .unwrap()
            .load_saved(&TrialId::parse(&item.id).unwrap())
            .unwrap()
    }

    fn expect_goal(saved: &SavedTrial, text: Option<&str>) {
        match (saved.trial().input.goal.as_ref(), text) {
            (None, None) => {}
            (Some(goal), Some(text)) => {
                assert_eq!(goal.text, text);
                assert_eq!(goal.version, hash_goal(text).unwrap());
            }
            _ => panic!("persisted goal differs from real input"),
        }
    }

    #[test]
    fn actual_multiline_scalar_boundary_rejects_without_truncating() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        f.choose(&input::wav(1));
        let valid = format!("日本\n{}", "😀".repeat(997));
        assert_eq!(valid.chars().count(), 1000);
        enter_goal(&mut f, &format!("{valid}終"));
        assert!(!f.control("history-save").enabled);
        assert!(!f.control("history-save-analyze").enabled);
        assert!(
            f.text.contains("1,000") || f.text.contains("1000"),
            "missing length explanation: {}",
            f.text
        );
        assert!(f.trials().is_empty());
        // Select-all is unnecessary: remove exactly one scalar to prove no silent truncation.
        for pressed in [true, false] {
            f.frame(vec![key_event(egui::Key::Backspace, pressed, false)]);
        }
        f.wait(|f| u::quota(&f.app).is_some() && f.control("history-save").enabled);
        press(&mut f, "history-save");
        f.settle();
        let disk = f.trials();
        assert_eq!(disk.len(), 1);
        assert_eq!(disk[0].document["input"]["goal"]["text"], valid);
        assert_eq!(disk[0].original, input::wav(1));
        f.no_post();
    }

    #[test]
    fn actual_clear_and_changed_goal_preserve_past_trial() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        enter_goal(&mut f, " 目標A\n😀 ");
        let a = save(&mut f, 1);
        expect_goal(&a, Some(" 目標A\n😀 "));
        enter_goal(&mut f, "目標B");
        let b = save(&mut f, 2);
        expect_goal(&b, Some("目標B"));
        enter_goal(&mut f, "解除する目標");
        press(&mut f, "history-goal-clear");
        let c = save(&mut f, 3);
        expect_goal(&c, None);
        let reader = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
        assert_eq!(reader.load_saved(a.trial_id()).unwrap().trial(), a.trial());
        assert_eq!(reader.load_saved(b.trial_id()).unwrap().trial(), b.trial());
        f.no_post();
    }

    #[test]
    fn actual_failed_save_retry_keeps_goal_without_analysis_or_send() {
        let mut f = Fixture::with_reference(true, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        enter_goal(&mut f, "失敗でも固定\n😀");
        f.choose(&input::wav(1));
        h::install(&mut f.app, None, Fault::SpawnOnce);
        press(&mut f, "history-save-analyze");
        f.settle();
        assert!(f.trials().is_empty());
        press(&mut f, "history-show");
        press(&mut f, "history-retry-save");
        f.settle();
        let disk = f.trials();
        assert_eq!(disk.len(), 1);
        assert_eq!(
            disk[0].document["input"]["goal"]["text"],
            "失敗でも固定\n😀"
        );
        assert_eq!(disk[0].original, input::wav(1));
        assert!(disk[0].runs.is_empty());
        assert_eq!(h::probe(&f.app).analyses, 0);
        f.no_post();
    }

    #[test]
    fn actual_unsaved_goal_blocks_restore_and_exit_cancel_preserves_input() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        f.frame(vec![]); // let initial automatic progress publication finish
        enter_goal(&mut f, "未保存目標");
        let before = snapshot(&f);
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            Decision::Blocked
        ));
        let out = harness_tests::frame(&f.ctx, &mut f.app, true);
        assert!(!closes(&out));
        assert!(h::probe(&f.app).exit_confirmation);
        let out = press(&mut f, "history-exit-cancel");
        assert!(!closes(&out));
        assert_eq!(snapshot(&f), before);
        let saved = save(&mut f, 1);
        expect_goal(&saved, Some("未保存目標"));
        f.no_post();
    }

    #[test]
    fn actual_reuse_cancel_replace_and_restarted_saved_goal() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        enter_goal(&mut f, "保存済み目標\n😀");
        let a = save(&mut f, 1);
        enter_goal(&mut f, "保持する下書き");
        u::close_reading(&mut f.app).unwrap();
        open_detail(&mut f, a.trial_id());
        press(&mut f, "history-goal-reuse");
        f.frame(vec![]); // the release dispatch creates the confirmation for the next frame
        assert!(f.text.contains("保持する下書き") && f.text.contains("保存済み目標"));
        press(&mut f, "history-goal-cancel");
        press(&mut f, "history-hide");
        preparation(&mut f);
        let b = save(&mut f, 2);
        expect_goal(&b, Some("保持する下書き"));
        enter_goal(&mut f, "置換する下書き");
        u::close_reading(&mut f.app).unwrap();
        open_detail(&mut f, a.trial_id());
        press(&mut f, "history-goal-reuse");
        press(&mut f, "history-goal-replace");
        press(&mut f, "history-hide");
        preparation(&mut f);
        let c = save(&mut f, 3);
        assert_eq!(c.trial().input.goal, a.trial().input.goal);
        assert_eq!(c.trial().input.capture, b.trial().input.capture);
        f.release_owner();
        f.app = OwnedTestApp(Some(WordApp::new_with_storage(
            &f.ctx,
            wordweave5::store::Storage::at(f.root.join("data")),
        )));
        f.owner_released = false;
        u::install_open(&mut f.app, f.store.clone(), Ok(f.wire.clone()));
        open_detail(&mut f, a.trial_id());
        press(&mut f, "history-goal-reuse");
        press(&mut f, "history-hide");
        preparation(&mut f);
        let d = save(&mut f, 4);
        assert_eq!(d.trial().input.goal, a.trial().input.goal);
        assert_eq!(
            HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
                .unwrap()
                .load_saved(a.trial_id())
                .unwrap()
                .trial(),
            a.trial()
        );
        f.no_post();
    }

    #[test]
    fn goal_edit_before_estimate_collection_discards_old_quote() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        f.choose(&input::wav(1));
        f.settle();
        // No UI polling between spawning the real estimate and changing its
        // input: even a completed OS thread still has an uncollected result.
        f.app
            .history_jobs
            .set_goal("古い容量見積の目標".into())
            .unwrap();
        f.app.update_local_input(None);
        assert!(h::probe(&f.app).worker);
        assert!(
            f.app.local_input_permission().is_ok(),
            "an outstanding estimate must permit real goal editing"
        );
        f.app.history_jobs.set_goal("新しい目標😀".into()).unwrap();
        assert!(u::quota(&f.app).is_none());
        f.wait(|f| !h::probe(&f.app).worker && u::quota(&f.app).is_some());
        press(&mut f, "history-save");
        f.settle();
        let trials = f.trials();
        assert_eq!(trials.len(), 1);
        assert_eq!(trials[0].document["input"]["goal"]["text"], "新しい目標😀");
        assert_eq!(trials[0].original, input::wav(1));
        f.no_post();
    }

    #[test]
    fn duplicate_confirmation_disables_goal_edit_until_explicit_choice() {
        for approve in [false, true] {
            let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
            f.size = egui::vec2(1280., 2200.);
            enter_goal(&mut f, "元の目標");
            let a = save(&mut f, 1);
            enter_goal(&mut f, "重複保存時の目標");
            f.settle();
            f.frame(vec![]);
            f.choose(&input::wav(1));
            press(&mut f, "history-save");
            f.settle();
            f.frame(vec![]);
            assert!(!goal_control(&f, "history-input-goal").3);
            assert!(!goal_control(&f, "history-goal-clear").3);
            assert_eq!(f.trials().len(), 1);
            press(
                &mut f,
                if approve {
                    "history-duplicate-confirm"
                } else {
                    "history-duplicate-cancel"
                },
            );
            f.settle();
            f.frame(vec![]);
            if approve {
                let trials = f.trials();
                assert_eq!(trials.len(), 2);
                let other = trials
                    .iter()
                    .find(|t| t.id != a.trial_id().as_str())
                    .unwrap();
                assert_eq!(other.document["input"]["goal"]["text"], "重複保存時の目標");
            } else {
                assert_eq!(f.trials().len(), 1);
                let b = save(&mut f, 2);
                expect_goal(&b, Some("重複保存時の目標"));
            }
            assert_eq!(
                HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
                    .unwrap()
                    .load_saved(a.trial_id())
                    .unwrap()
                    .trial(),
                a.trial()
            );
            f.no_post();
        }
    }

    #[test]
    fn ready_goal_edit_clear_advances_evidence_and_exit_discard_is_explicit() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(1280., 2200.);
        // An open Qwen preparation owns volatile controller state. Compare
        // Ready with the same closed-dialog lifecycle on both sides.
        u::close_reading(&mut f.app).unwrap();
        f.wait(|f| matches!(f.app.observe_restore_runtime().decision(), Decision::Ready));
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            Decision::Ready
        ));
        let ready_epoch = h::probe(&f.app).epoch;
        preparation(&mut f);
        enter_goal(&mut f, "Ready後の目標");
        u::close_reading(&mut f.app).unwrap();
        f.settle();
        f.frame(vec![]);
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            Decision::Blocked
        ));
        assert_eq!(f.app.history_jobs.goal(), "Ready後の目標");
        preparation(&mut f);
        press(&mut f, "history-goal-clear");
        u::close_reading(&mut f.app).unwrap();
        f.wait(|f| matches!(f.app.observe_restore_runtime().decision(), Decision::Ready));
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            Decision::Ready
        ));
        assert_ne!(
            h::probe(&f.app).epoch,
            ready_epoch,
            "returning to empty must not reuse old Ready evidence"
        );
        preparation(&mut f);
        enter_goal(&mut f, "明示破棄する目標");
        u::close_reading(&mut f.app).unwrap();
        f.settle();
        f.frame(vec![]);
        let before = snapshot(&f);
        assert!(!closes(&harness_tests::frame(&f.ctx, &mut f.app, true)));
        let mut out = press(&mut f, "history-exit-discard");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !closes(&out) {
            assert!(Instant::now() < deadline, "explicit discard did not finish");
            out = f.frame_capture(vec![]);
            thread::yield_now();
        }
        assert_eq!(snapshot(&f), before);
        assert!(f.trials().is_empty());
        f.no_post();
    }

    #[test]
    fn actual_goal_keyboard_reach_and_blank_validation() {
        let mut f = Fixture::with_reference(false, false, Some(input::EXAMPLE.into()));
        f.size = egui::vec2(820., 1000.);
        f.zoom = 1.25;
        f.frame(vec![]);
        f.choose(&input::wav(1));
        f.tab_to("history-input-goal");
        f.frame(vec![egui::Event::Text(" \n　".into())]);
        assert!(!f.control("history-save").enabled);
        assert!(
            f.text.contains("空白"),
            "missing blank explanation: {}",
            f.text
        );
        f.tab_to("history-goal-clear");
        f.frame(vec![key_event(egui::Key::Enter, true, false)]);
        f.frame(vec![key_event(egui::Key::Enter, false, false)]);
        f.wait(|f| u::quota(&f.app).is_some() && f.control("history-save").enabled);
        press(&mut f, "history-save");
        f.settle();
        assert!(f.trials()[0].document["input"]["goal"].is_null());
        f.no_post();
    }
}
