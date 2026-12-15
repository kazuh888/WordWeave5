//! Independent 4A-U / J07 acceptance tests for the normal Windows application.
//! Registered from app.rs under cfg(all(test, windows, not(feature="early-trial"))).
//! H and U synthetic hosts share HostFixtureLease for their process-wide writer.
//! The lease does not serialize UI and worker activity inside a fixture.
//! Execution evidence belongs in the task results, not this source header.
//!
//! Thin cfg(test) adapter: history_jobs::ui_test_support as u.
//! Types below belong to this test module. Adapter signatures:
//! install_open(&mut WordApp, Arc<dyn CredentialStore>, Result<Arc<dyn Transport>, SafeError>)
//!   Inject ONLY the transport factory result and credential boundary used by
//!   the REAL open_qwen_reading. No alternate dialog constructor/behavior.
//! selected(&mut WordApp, PathBuf) -> Result<(), String>
//!   Deliver a file chooser result to the REAL selection/decode/adoption path.
//! recorded(&mut WordApp, Vec<u8>, Option<String>) -> Result<(), String>
//!   Deliver synthetic recorder finish bytes/warnings to the real adoption path.
//! preview(&WordApp) -> Preview             // raw observed state, no derived oracle
//! controls(&egui::Context) -> Vec<Control>  // actual rendered Responses this frame
//! quota(&WordApp) -> Option<Quota>         // production preflight values displayed
//! selected_praat(&WordApp) -> Option<PathBuf>
//! praat_choice(&mut WordApp, Option<PathBuf>) -> Result<(), String>
//!   Deliver picker result ONLY; None is picker cancellation, not explicit reset.
//! close_reading(&mut WordApp) -> Result<(), String>
//!   Invoke the actual hide/close action; must not directly drop history state.
//! stop_and_join(&mut WordApp)              // teardown real dialog/runtime/decoder
//! All seams instance-local; no OS credentials, HTTP, device, executable search,
//! environment mutation, or result injection. Controls carry actual Id/rect/
//! clip/enabled. Adapter must not manufacture controls, labels, quota, or bytes.
//! The implementation owner adds instrumentation; assertions remain author-owned.
//!
//! Focused command: cargo test --locked --bin wordweave5 app::history_job_ui_tests::
//! Use the normal test-thread setting; lease acquisition is outside job deadlines.
//! First use --list and require all tests below; missing seam/compile errors are
//! NOT behavioral RED. No ignored tests, fallback Option POST count, or fake GREEN.

use super::history_jobs::{test_support as h, ui_test_support as u};
use super::history_jobs_tests::{Fault, Gate, HostFixtureLease, Phase};
use super::*;
use std::sync::atomic::Ordering;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{mpsc, Arc},
    thread,
};
use wordweave5::audio_history::{AnalysisRunState, HistoryReader};

#[path = "../../tools/qwen-audio/tests/fixtures/reuse/mod.rs"]
mod wire_fixture;
use wire_fixture::{Reply, Store, Wire};

#[derive(Clone, Debug)]
pub(super) struct Control {
    pub key: &'static str,
    pub id: egui::Id,
    pub rect: egui::Rect,
    pub clip: egui::Rect,
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Preview {
    pub original: Vec<u8>,
    pub playback: Vec<u8>,
    pub reference: String,
    pub warnings: Vec<String>,
    pub origin: String, // actual visible origin description
    pub loading: bool,
}
#[derive(Clone, Debug)]
pub(super) struct Quota {
    pub retained: u64,
    pub additional: u64,
    pub limit: u64,
    pub warning: bool,
    pub destination: PathBuf,
}
#[derive(Debug, PartialEq)]
struct DiskTrial {
    id: String,
    original: Vec<u8>,
    reference: String,
    document: serde_json::Value,
    runs: Vec<(String, AnalysisRunState, Option<Vec<u8>>)>,
}

// Drop the actual WordApp before removing files and marking the shared lease clean.
struct OwnedTestApp(Option<WordApp>);
impl std::ops::Deref for OwnedTestApp {
    type Target = WordApp;
    fn deref(&self) -> &WordApp {
        self.0.as_ref().expect("fixture app already dropped")
    }
}
impl std::ops::DerefMut for OwnedTestApp {
    fn deref_mut(&mut self) -> &mut WordApp {
        self.0.as_mut().expect("fixture app already dropped")
    }
}

struct Fixture {
    ctx: egui::Context,
    app: OwnedTestApp,
    root: PathBuf,
    wire: Arc<Wire>,
    store: Arc<Store>,
    size: egui::Vec2,
    zoom: f32,
    text: String,
    owner_released: bool,
    // Last: retain shared resource ownership through cleanup and unwinding.
    lease: HostFixtureLease,
}
impl Fixture {
    fn new(configured: bool, factory_fails: bool) -> Self {
        Self::with_reference(configured, factory_fails, None)
    }
    fn with_reference(configured: bool, factory_fails: bool, reference: Option<String>) -> Self {
        Self::with_reply(configured, factory_fails, reference, Reply::Network)
    }
    fn with_reply(
        configured: bool,
        factory_fails: bool,
        reference: Option<String>,
        reply: Reply,
    ) -> Self {
        let lease = HostFixtureLease::acquire();
        let (ctx, mut app, root) = harness_tests::fixture();
        assert!(root.is_absolute() && root.starts_with(std::env::temp_dir()));
        assert_eq!(app.storage.as_ref().unwrap().dir, root.join("data"));
        let store = if configured {
            Store::configured()
        } else {
            Store::new(None)
        };
        let wire = Wire::new(reply);
        let transport: Result<Arc<dyn qwen_audio::Transport>, qwen_audio::SafeError> =
            if factory_fails {
                Err(qwen_audio::SafeError::new(
                    qwen_audio::ErrorCode::Network,
                    qwen_audio::SendDisposition::NotSent,
                ))
            } else {
                Ok(wire.clone())
            };
        u::install_open(&mut app, store.clone(), transport);
        let mut synthetic = wordweave5::model::parse_deck(
            "id\tbase\tmeaning\tlevel\tbusiness\televated\tregister\tusage\tcontext\texample\ttranslation\tanswers\tquestion\texplanation\ttag\nu_fixture\tbright\t明るい\t中学\tbright\tbright\t標準\t合成用法\t合成状況\tThe sun is ___.\t合成訳\tbright\t合成質問\t合成解説\t合成\n"
        ).unwrap().remove(0);
        if let Some(reference) = reference {
            synthetic.example = reference;
        }
        *app.deck.first_mut().expect("FIXTURE: deck slot") = synthetic;
        let entry = app.deck.first().expect("FIXTURE: synthetic deck").clone();
        app.open_qwen_reading(&entry);
        let mut f = Self {
            ctx,
            app: OwnedTestApp(Some(app)),
            root,
            wire,
            store,
            size: egui::vec2(1120., 850.),
            zoom: 1.,
            text: String::new(),
            owner_released: false,
            lease,
        };
        f.frame(vec![]);
        assert!(f.app.qwen_dialog.is_some(), "local preparation unavailable");
        f
    }
    fn release_owner(&mut self) {
        assert!(self.app.0.is_some(), "fixture owner already released");
        self.app.join_history_playback_fixture();
        h::shutdown_and_join(&mut self.app);
        u::stop_and_join(&mut self.app);
        drop(self.app.0.take());
        // Set only after all joins and the real WordApp/Storage destructor return.
        self.owner_released = true;
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
        self.frame_capture(events);
    }
    fn frame_capture(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.set_zoom_factor(self.zoom);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let output = self.ctx.run(input, |ctx| self.app.update_ui(ctx));
        self.text.clear();
        for shape in &output.shapes {
            harness_tests::shape_text(&shape.shape, &mut self.text);
        }
        output
    }
    fn control(&self, key: &str) -> Control {
        u::controls(&self.ctx)
            .into_iter()
            .find(|c| c.key == key)
            .unwrap_or_else(|| {
                panic!(
                    "actual rendered control missing: {key}; {}",
                    self.diagnostics()
                )
            })
    }
    // Synthetic fixture output only. Never use this diagnostic with real data.
    fn diagnostics(&self) -> String {
        format!(
            "size={:?} requested_zoom={} actual_zoom={} focus={:?} controls={:?} painted_text={:?}",
            self.size,
            self.zoom,
            self.ctx.zoom_factor(),
            self.ctx.memory(|m| m.focused()),
            u::controls(&self.ctx),
            self.text
        )
    }
    fn activate(&mut self, key: &str) {
        self.frame(vec![]);
        let control = self.control(key);
        assert!(
            control.enabled,
            "control disabled: {key}; {}",
            self.diagnostics()
        );
        self.ctx.memory_mut(|m| m.request_focus(control.id));
        self.frame(vec![key_event(egui::Key::Enter, true, false)]);
        self.frame(vec![key_event(egui::Key::Enter, false, false)]);
    }
    fn tab_to(&mut self, key: &str) {
        for _ in 0..100 {
            self.frame(vec![key_event(egui::Key::Tab, true, false)]);
            self.frame(vec![key_event(egui::Key::Tab, false, false)]);
            if let Some(c) = u::controls(&self.ctx).into_iter().find(|c| c.key == key) {
                if self.ctx.memory(|m| m.has_focus(c.id)) {
                    assert!(
                        c.enabled && c.rect.is_finite(),
                        "focused control disabled/nonfinite: {key}; control={c:?}; {}",
                        self.diagnostics()
                    );
                    assert!(
                        c.clip.intersects(c.rect),
                        "focused control clipped: {key}; control={c:?}; {}",
                        self.diagnostics()
                    );
                    assert!(
                        c.rect.right() <= self.size.x + 1.,
                        "focused control exceeds right boundary: {key}; control={c:?}; {}",
                        self.diagnostics()
                    );
                    return;
                }
            }
        }
        panic!("keyboard cannot reach {key}; {}", self.diagnostics());
    }
    fn wait(&mut self, predicate: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        self.wait_until(end, predicate);
    }
    fn wait_until(&mut self, end: Instant, predicate: impl Fn(&Self) -> bool) {
        loop {
            self.frame(vec![]);
            if predicate(self) {
                return;
            }
            assert!(
                Instant::now() < end,
                "FIXTURE/job failed to reach observable state"
            );
            thread::yield_now();
        }
    }
    fn settle(&mut self) {
        self.wait(|f| !h::probe(&f.app).worker);
    }
    fn choose(&mut self, bytes: &[u8]) -> PathBuf {
        let path = self.root.join("selected.wav");
        fs::write(&path, bytes).unwrap();
        u::selected(&mut self.app, path.clone()).unwrap();
        self.wait(|f| !u::preview(&f.app).loading && u::quota(&f.app).is_some());
        assert_eq!(
            u::preview(&self.app).original,
            bytes,
            "FIXTURE: selection not adopted"
        );
        path
    }
    fn no_post(&self) {
        assert_eq!(
            self.wire.count(),
            0,
            "actual mock Transport received a request"
        );
        assert_eq!(
            self.store.saves.load(Ordering::SeqCst),
            0,
            "local action changed credentials"
        );
    }
    fn trials(&self) -> Vec<DiskTrial> {
        let storage = self.app.storage.as_ref().unwrap();
        let progress = storage.read_progress().unwrap();
        let reader = HistoryReader::new(storage);
        let view = reader.read_snapshot(progress.audio_history.as_ref());
        assert!(view.diagnostics.is_empty());
        view.trials
            .into_iter()
            .map(|v| {
                assert!(v.diagnostics.is_empty() && v.original_available);
                let doc = v.document;
                let runs = doc
                    .analysis
                    .keys()
                    .map(|id| {
                        let a = reader.read_analysis(&doc, id).unwrap();
                        let report = a
                            .run
                            .result
                            .as_ref()
                            .map(|b| reader.read_original(b).unwrap());
                        (id.as_str().to_owned(), a.run.state, report)
                    })
                    .collect();
                DiskTrial {
                    id: doc.id.as_str().into(),
                    original: reader.read_original(&doc.input.audio.original).unwrap(),
                    reference: doc.input.reference.text.clone(),
                    document: serde_json::to_value(&doc).unwrap(),
                    runs,
                }
            })
            .collect()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let already_panicking = thread::panicking();
        let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.app.0.is_some() {
                self.release_owner();
            }
            assert!(self.owner_released, "fixture owner release did not finish");
            fs::remove_dir_all(&self.root)
        }));
        match cleanup {
            Ok(Ok(())) => self.lease.mark_clean(),
            Ok(Err(error)) if already_panicking => {
                eprintln!("history UI fixture cleanup failed: {error}")
            }
            Ok(Err(error)) => panic!("history UI fixture cleanup failed: {error}"),
            Err(_) if already_panicking => {
                eprintln!("history UI fixture cleanup panicked; access remains unavailable")
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}
fn key_event(key: egui::Key, pressed: bool, repeat: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: egui::Modifiers::NONE,
    }
}
fn wav() -> Vec<u8> {
    wire_fixture::wav(1, 16_000, 16_000)
}
fn inventory(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        if !path.exists() {
            return;
        }
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            assert!(!entry.file_type().unwrap().is_symlink());
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().into(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

#[test]
fn j07_u01_selection_freezes_original_and_save_does_not_analyze_or_post() {
    let mut f = Fixture::new(true, false);
    let bytes = wav();
    let path = f.choose(&bytes);
    let preview = u::preview(&f.app);
    fs::write(&path, b"replacement after validated selection").unwrap();
    f.activate("history-save");
    f.settle();
    let trials = f.trials();
    assert_eq!(trials.len(), 1);
    assert_eq!(trials[0].original, bytes);
    assert_eq!(trials[0].reference, preview.reference);
    assert!(trials[0].runs.is_empty());
    assert_eq!(h::probe(&f.app).analyses, 0);
    assert_eq!(u::preview(&f.app), preview);
    f.no_post();
}

#[test]
fn j07_u02_unconfigured_qwen_allows_local_save_and_missing_praat_partial_result() {
    let mut f = Fixture::new(false, false);
    f.choose(&wav());
    assert!(u::selected_praat(&f.app).is_none());
    f.activate("history-save-analyze");
    f.settle();
    let trials = f.trials();
    assert_eq!(trials.len(), 1);
    assert_eq!(trials[0].runs.len(), 1);
    assert!(trials[0].runs[0].2.is_some());
    assert_eq!(h::probe(&f.app).analyses, 1);
    f.activate("history-show");
    assert!(f.text.contains("F0") && f.text.contains("利用不可"));
    assert!(f.text.contains("dBFS"));
    f.no_post();
}

#[test]
fn j07_u03_transport_factory_failure_keeps_local_preparation_and_reason_visible() {
    let mut f = Fixture::new(false, true);
    f.choose(&wav());
    assert!(f.text.contains("接続") || f.text.contains("通信"));
    assert!(u::controls(&f.ctx)
        .iter()
        .filter(|c| c.key == "qwen-send")
        .all(|c| !c.enabled));
    f.activate("history-save-analyze");
    f.settle();
    assert_eq!(f.trials().len(), 1);
    assert_eq!(h::probe(&f.app).analyses, 1);
    f.no_post();
}

#[test]
fn j07_u04_praat_only_explicit_picker_choice_and_picker_cancel_preserves_choice() {
    let mut f = Fixture::new(true, false);
    f.choose(&wav());
    // Inert file: save-only below MUST NOT start it or probe an alternative.
    let exe = f.root.join("explicitly-selected-inert.exe");
    fs::write(&exe, b"inert").unwrap();
    assert!(u::selected_praat(&f.app).is_none());
    u::praat_choice(&mut f.app, Some(exe.clone())).unwrap();
    assert_eq!(u::selected_praat(&f.app), Some(exe.clone()));
    u::praat_choice(&mut f.app, None).unwrap();
    assert_eq!(u::selected_praat(&f.app), Some(exe));
    f.activate("history-save");
    f.settle();
    assert_eq!(h::probe(&f.app).analyses, 0);
    f.no_post();
    // Product PATH/environment/tree probing absence additionally needs static review.
}

#[test]
fn j07_u05_recording_finish_warning_and_preview_survive_local_save() {
    let mut f = Fixture::new(false, false);
    let warning =
        "録音機器の問題で途中までの音声を取得しました。この画面で原音を確認してください。"
            .to_owned();
    u::recorded(&mut f.app, wav(), Some("SECRET-device-id".into())).unwrap();
    f.wait(|f| u::quota(&f.app).is_some());
    let before = u::preview(&f.app);
    assert_eq!(before.original, wav());
    assert!(!before.playback.is_empty());
    assert!(before.warnings.contains(&warning));
    assert!(before.origin.contains("録音"));
    assert!(f.text.contains(&warning));
    assert!(f.text.contains("現在の音声　未保存"), "{}", f.diagnostics());
    assert!(
        !f.text.contains("途中までの音声を保存しました"),
        "{}",
        f.diagnostics()
    );
    assert!(!f.text.contains("SECRET-device-id"));
    f.activate("history-save");
    f.settle();
    assert_eq!(u::preview(&f.app), before);
    assert!(
        f.text.contains("現在の音声　保存済み"),
        "{}",
        f.diagnostics()
    );
    let trials = f.trials();
    assert_eq!(trials[0].original, before.original);
    assert_eq!(
        trials[0].document["input"]["audio"]["warnings"],
        serde_json::json!(["partial_recording"])
    );
    assert!(!trials[0].document.to_string().contains("SECRET-device-id"));
    f.no_post();
}

#[test]
fn j07_u06_preflight_displays_destination_capacity_retention_without_creating_intent() {
    let mut f = Fixture::new(false, false);
    let before = inventory(&f.root.join("data/audio-history"));
    f.choose(&wav());
    f.wait(|f| u::quota(&f.app).is_some());
    let q = u::quota(&f.app).unwrap();
    assert_eq!(q.limit, 2 * 1024 * 1024 * 1024);
    assert!(q.additional >= wav().len() as u64);
    assert!(q.destination.starts_with(f.root.join("data")));
    assert_eq!(q.warning, q.retained >= q.limit * 4 / 5);
    assert!(
        f.text.contains("容量") && f.text.contains("保存先"),
        "preflight capacity/destination not painted; {}",
        f.diagnostics()
    );
    assert!(
        f.text.contains("自動削除") || f.text.contains("無期限"),
        "preflight retention policy not painted; {}",
        f.diagnostics()
    );
    assert_eq!(inventory(&f.root.join("data/audio-history")), before);
    assert!(f.trials().is_empty());
    f.no_post();
}

#[test]
fn j07_u07_duplicate_requires_visible_explicit_confirmation_and_cancel_preserves_record() {
    let mut f = Fixture::new(false, false);
    f.choose(&wav());
    f.activate("history-save");
    f.settle();
    let saved = f.trials();
    f.choose(&wav());
    f.activate("history-save");
    f.settle();
    assert_eq!(f.trials(), saved);
    assert!(f.text.contains("同じ音声") || f.text.contains("重複"));
    f.activate("history-duplicate-cancel");
    assert_eq!(f.trials(), saved);
    assert_eq!(u::preview(&f.app).original, wav());
    f.no_post();
}

#[test]
fn j07_u08_closed_dialog_result_save_failure_is_rescued_from_permanent_host_entry() {
    let mut f = Fixture::new(true, false);
    f.choose(&wav());
    h::install(&mut f.app, None, Fault::TerminalSaveOnce);
    f.activate("history-save-analyze");
    u::close_reading(&mut f.app).unwrap();
    f.settle();
    let before = h::probe(&f.app);
    let retained = before
        .retained
        .clone()
        .expect("FIXTURE: terminal save fault not reached");
    assert!(f.app.qwen_dialog.is_none());
    f.activate("history-show");
    assert!(f.text.contains("未保存"));
    f.tab_to("history-retry-save");
    f.activate("history-retry-save");
    f.settle();
    let saved = f.trials();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, retained.trial);
    assert_eq!(saved[0].runs.len(), 1);
    assert_eq!(saved[0].runs[0].0, retained.run);
    assert_eq!(saved[0].runs[0].2.as_ref(), Some(&retained.report));
    assert_eq!(h::probe(&f.app).analyses, before.analyses);
    assert_eq!(h::probe(&f.app).decodes, before.decodes);
    f.no_post();
}

#[test]
fn j07_u09_close_during_local_job_still_commits_result() {
    let mut f = Fixture::new(false, false);
    f.choose(&wav());
    f.activate("history-save-analyze");
    u::close_reading(&mut f.app).unwrap();
    f.settle();
    let saved = f.trials();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].original, wav());
    assert_eq!(saved[0].runs.len(), 1);
    assert!(saved[0].runs[0].2.is_some());
    f.activate("history-show");
    assert!(f.text.contains("保存済み"));
    f.no_post();
}

#[test]
fn j07_u10_cancel_button_after_running_commit_preserves_original_and_cancels_run() {
    let mut f = Fixture::new(true, false);
    f.choose(&wav());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    h::install(
        &mut f.app,
        Some(Gate {
            phase: Phase::RunningAfterCommit,
            entered: entered_tx,
            release: release_rx,
        }),
        Fault::None,
    );
    // Watchdog releases even on assertion unwind; no stranded worker during Drop.
    let (done_tx, done_rx) = mpsc::channel();
    let watchdog = thread::spawn(move || {
        let done = done_rx.recv_timeout(Duration::from_secs(10)).is_ok();
        let _ = release_tx.send(());
        done
    });
    f.activate("history-save-analyze");
    f.wait(|_| entered_rx.try_recv().is_ok());
    let saved = f.trials();
    assert_eq!(saved[0].runs[0].1, AnalysisRunState::Running);
    f.tab_to("history-cancel");
    f.activate("history-cancel");
    done_tx.send(()).unwrap();
    assert!(watchdog.join().unwrap(), "UI blocked before cancellation");
    f.settle();
    let cancelled = f.trials();
    assert_eq!(cancelled[0].id, saved[0].id);
    assert_eq!(cancelled[0].original, wav());
    assert_eq!(cancelled[0].runs[0].0, saved[0].runs[0].0);
    assert_eq!(cancelled[0].runs[0].1, AnalysisRunState::Cancelled);
    assert!(cancelled[0].runs[0].2.is_none());
    f.no_post();
}

#[test]
fn j07_u11_standard_narrow_and_zoom_keep_controls_reachable_by_tab() {
    for (width, zoom) in [(1120., 1.), (480., 1.), (480., 1.5), (1120., 2.)] {
        let reference =
            "This synthetic reference has several sentences for wrapping and scrolling. "
                .repeat(30);
        let mut f = Fixture::with_reference(false, false, Some(reference.clone()));
        f.size.x = width;
        f.zoom = zoom;
        u::recorded(&mut f.app, wav(), Some("synthetic-device-warning".into())).unwrap();
        f.wait(|f| u::quota(&f.app).is_some());
        assert_eq!(u::preview(&f.app).reference, reference);
        assert!(!u::preview(&f.app).warnings.is_empty());
        for key in [
            "history-save",
            "history-save-analyze",
            "history-praat-select",
        ] {
            f.tab_to(key);
        }
        assert!(f.trials().is_empty());
        f.no_post();
    }
}

#[test]
fn j07_u12_empty_input_disabled_and_enter_repeat_never_creates_second_trial() {
    let mut f = Fixture::new(false, false);
    for key in ["history-save", "history-save-analyze"] {
        assert!(!f.control(key).enabled);
    }
    f.choose(&wav());
    let c = f.control("history-save");
    f.ctx.memory_mut(|m| m.request_focus(c.id));
    f.frame(vec![key_event(egui::Key::Enter, true, false)]);
    for _ in 0..3 {
        f.frame(vec![key_event(egui::Key::Enter, true, true)]);
    }
    f.frame(vec![key_event(egui::Key::Enter, false, false)]);
    f.settle();
    assert_eq!(f.trials().len(), 1);
    assert_eq!(h::probe(&f.app).analyses, 0);
    f.no_post();
}

#[test]
fn j07_u13_duplicate_confirm_creates_exactly_one_additional_trial_without_analysis() {
    let mut f = Fixture::new(false, false);
    f.choose(&wav());
    f.activate("history-save");
    f.settle();
    let saved = f.trials();
    f.choose(&wav());
    f.activate("history-save");
    f.settle();
    assert_eq!(f.trials(), saved);
    f.tab_to("history-duplicate-confirm");
    f.activate("history-duplicate-confirm");
    f.settle();
    let confirmed = f.trials();
    assert_eq!(confirmed.len(), 2);
    assert_ne!(confirmed[0].id, confirmed[1].id);
    assert!(confirmed.iter().any(|t| t == &saved[0]));
    for trial in &confirmed {
        assert_eq!(trial.original, wav());
        assert!(trial.runs.is_empty());
    }
    assert_eq!(h::probe(&f.app).analyses, 0);
    f.no_post();
}

#[test]
fn j07_u14_failed_initial_save_preserves_input_and_retry_does_not_start_analysis() {
    let mut f = Fixture::new(true, false);
    f.choose(&wav());
    let preview = u::preview(&f.app);
    h::install(&mut f.app, None, Fault::SpawnOnce);
    f.activate("history-save-analyze");
    f.settle();
    assert!(f.trials().is_empty());
    assert_eq!(h::probe(&f.app).analyses, 0);
    assert_eq!(u::preview(&f.app), preview);
    f.activate("history-show");
    f.activate("history-retry-save");
    f.settle();
    let saved = f.trials();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].original, preview.original);
    assert_eq!(saved[0].reference, preview.reference);
    assert!(saved[0].runs.is_empty());
    assert_eq!(h::probe(&f.app).analyses, 0);
    f.no_post();
}

#[test]
fn j07_u15_new_selection_is_unsaved_while_previous_saved_trial_is_preserved() {
    let mut f = Fixture::new(false, false);
    f.choose(&wav());
    f.activate("history-save");
    f.settle();
    let saved = f.trials();
    assert_eq!(saved.len(), 1);
    assert!(
        f.text.contains("現在の音声　保存済み"),
        "{}",
        f.diagnostics()
    );
    let other = wire_fixture::wav(1, 16_000, 8_000);
    f.choose(&other);
    assert!(f.text.contains("現在の音声　未保存"), "{}", f.diagnostics());
    assert!(
        !f.text.contains("現在の音声　保存済み"),
        "{}",
        f.diagnostics()
    );
    assert_eq!(u::preview(&f.app).original, other);
    assert_eq!(f.trials(), saved);
    f.no_post();
}

#[test]
fn j07_u16_compressed_selection_shares_original_and_playback_and_records_close() {
    let mut f = Fixture::new(true, false);
    let bytes = include_bytes!("../../tools/qwen-audio/tests/fixtures/formats/tone.mp3");
    let path = f.root.join("synthetic.mp3");
    fs::write(&path, bytes).unwrap();
    u::selected(&mut f.app, path).unwrap();
    f.wait(|f| !u::preview(&f.app).loading && u::quota(&f.app).is_some());
    {
        let dialog = f.app.qwen_dialog.as_ref().unwrap();
        let selected = &dialog.local_selection().unwrap().audio;
        let controller = dialog
            .controller
            .selected_audio()
            .expect("controller selected input");
        assert_eq!(selected.bytes(), bytes);
        assert_ne!(selected.bytes(), selected.playback_wav());
        assert!(selected.playback_wav().starts_with(b"RIFF"));
        // AudioInput clones must retain the same Arc-backed allocations, not copies.
        assert_eq!(selected.bytes().as_ptr(), controller.bytes().as_ptr());
        assert_eq!(
            selected.playback_wav().as_ptr(),
            controller.playback_wav().as_ptr()
        );
        assert_eq!(
            dialog.playback().unwrap().as_ptr(),
            selected.playback_wav().as_ptr()
        );
        assert!(
            dialog.raw_audio.is_none(),
            "compressed playback duplicated into raw Vec"
        );
        assert!(dialog.restore_runtime_snapshot().has_raw_audio);
    }
    f.activate("history-save");
    f.settle();
    let saved = f.trials();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].original, bytes);
    let owner = f
        .app
        .qwen_dialog
        .as_ref()
        .unwrap()
        .controller
        .runtime_snapshot()
        .owner();
    u::close_reading(&mut f.app).unwrap();
    assert!(f.app.qwen_dialog.is_none());
    let retired =
        super::backup_ui::c0_evidence_tests::owner(&f.app.restore_runtime_evidence, owner)
            .retirement
            .expect("real retirement DTO");
    assert!(
        retired.content[4],
        "close lost compressed audio observation"
    );
    u::stop_and_join(&mut f.app);
    assert_eq!(f.trials(), saved);
    f.no_post();
}

// Independent U-R and post-operation quota acceptance; new product APIs are not required.
mod r2_addendum {
    use super::*;
    use wordweave5::audio_history::jobs::{HistoryWorker, JobControl};
    use wordweave5::audio_history::TrialId;

    impl Fixture {
        pub(super) fn reopen_history(&mut self) {
            h::shutdown_and_join(&mut self.app);
            u::stop_and_join(&mut self.app);
            drop(self.app.0.take());
            self.ctx = egui::Context::default();
            let storage = wordweave5::store::Storage::at(self.root.join("data")).unwrap();
            let mut app = WordApp::new_with_storage(&self.ctx, Ok(storage));
            let transport: Arc<dyn qwen_audio::Transport> = self.wire.clone();
            u::install_open(&mut app, self.store.clone(), Ok(transport));
            self.app.0 = Some(app);
            assert!(
                h::active_target(&self.app).is_none(),
                "fresh app retained an old target"
            );
            self.frame(vec![]);
        }
        fn inspect_run(&mut self, trial: &str, run: &str) {
            self.frame(vec![]);
            let targets: Vec<_> = u::controls(&self.ctx)
                .into_iter()
                .filter(|c| c.key == "history-inspect" || c.key == "history-inspect-recovery")
                .collect();
            assert_eq!(
                targets.len(),
                1,
                "single synthetic target must have one actual inspection control: {targets:?}; {}",
                self.diagnostics()
            );
            assert!(
                self.text.contains(trial) && self.text.contains(run),
                "target not displayed; {}",
                self.diagnostics()
            );
            self.ctx.memory_mut(|m| m.request_focus(targets[0].id));
            self.frame(vec![key_event(egui::Key::Enter, true, false)]);
            self.frame(vec![key_event(egui::Key::Enter, false, false)]);
            self.settle();
            assert!(
                self.text.contains(trial) && self.text.contains(run),
                "{}",
                self.diagnostics()
            );
        }
        fn no_processing_since(&self, analyses: usize, decodes: usize) {
            let p = h::probe(&self.app);
            assert_eq!(p.analyses, analyses);
            assert_eq!(p.decodes, decodes);
            self.no_post();
        }
        fn seed_running_from_saved(&mut self) -> (String, String) {
            self.choose(&wav());
            self.activate("history-save");
            self.settle();
            let trials = self.trials();
            assert_eq!(trials.len(), 1);
            let id = TrialId::parse(&trials[0].id).unwrap();
            let mut worker = HistoryWorker::for_store(self.app.storage.as_ref().unwrap()).unwrap();
            let saved = worker.load_saved(&id).unwrap();
            let started = worker
                .prepare_local(&saved, &JobControl::new(700, 0))
                .unwrap_or_else(|_| panic!("FIXTURE: real Running preparation failed"));
            let run = started.run().id.as_str().to_owned();
            drop(started);
            drop(worker); // Deliberately never call measure_local.
            assert_eq!(self.trials()[0].runs[0].1, AnalysisRunState::Running);
            (id.as_str().into(), run)
        }
    }

    #[test]
    fn ur01_reopened_running_without_candidate_requires_explicit_confirmation() {
        let mut f = Fixture::new(true, false);
        let (trial, run) = f.seed_running_from_saved();
        f.reopen_history();
        let saved = f.trials();
        let bytes = inventory(&f.root.join("data/audio-history"));
        f.activate("history-show");
        f.activate("history-interrupted");
        f.settle();
        f.inspect_run(&trial, &run);
        assert_eq!(f.trials(), saved);
        assert_eq!(inventory(&f.root.join("data/audio-history")), bytes);
        assert!(u::controls(&f.ctx)
            .iter()
            .filter(|c| c.key == "history-recover-run")
            .all(|c| !c.enabled));
        f.activate("history-keep-pending");
        assert_eq!(f.trials(), saved);
        f.activate("history-interrupted");
        f.settle();
        f.inspect_run(&trial, &run);
        f.activate("history-interrupt");
        f.settle();
        let after = f.trials();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, trial);
        assert_eq!(after[0].original, saved[0].original);
        assert_eq!(after[0].reference, saved[0].reference);
        assert_eq!(after[0].runs.len(), 1);
        assert_eq!(after[0].runs[0].0, run);
        assert_eq!(after[0].runs[0].1, AnalysisRunState::Interrupted);
        assert!(after[0].runs[0].2.is_none());
        f.no_processing_since(0, 0);
    }

    #[test]
    fn ur03_reopened_terminal_candidate_is_preserved_until_explicit_same_run_recovery() {
        let mut f = Fixture::new(true, false);
        f.choose(&wav());
        h::install(&mut f.app, None, Fault::TerminalSaveOnce);
        f.activate("history-save-analyze");
        f.settle();
        let pending = h::probe(&f.app)
            .retained
            .expect("FIXTURE: terminal failure not reached");
        let saved = f.trials();
        assert_eq!(saved[0].runs[0].1, AnalysisRunState::Running);
        f.reopen_history();
        let bytes = inventory(&f.root.join("data/audio-history"));
        f.activate("history-show");
        f.activate("history-recovery");
        f.settle();
        f.inspect_run(&pending.trial, &pending.run);
        assert!(
            f.text.contains(&pending.operation),
            "wrong candidate: {}",
            f.diagnostics()
        );
        assert_eq!(inventory(&f.root.join("data/audio-history")), bytes);
        f.activate("history-keep-pending");
        assert_eq!(f.trials(), saved);
        assert_eq!(inventory(&f.root.join("data/audio-history")), bytes);
        f.activate("history-recovery");
        f.settle();
        f.inspect_run(&pending.trial, &pending.run);
        f.activate("history-recover-run");
        f.settle();
        let after = f.trials();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, pending.trial);
        assert_eq!(after[0].runs.len(), 1);
        assert_eq!(after[0].runs[0].0, pending.run);
        assert_eq!(after[0].runs[0].2.as_ref(), Some(&pending.report));
        assert_eq!(after[0].original, saved[0].original);
        assert_eq!(after[0].reference, saved[0].reference);
        f.no_processing_since(0, 0);
    }

    fn actual_quota(f: &Fixture) -> (u64, u64) {
        let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
        let ledger = worker.quota().unwrap();
        (ledger.retained_bytes, ledger.limit_bytes)
    }

    #[test]
    fn uq03_committed_capacity_is_current_after_close_and_permanent_entry_reopen() {
        let mut f = Fixture::new(true, false);
        f.choose(&wav());
        let before = actual_quota(&f);
        f.activate("history-save");
        f.settle();
        let saved = f.trials();
        assert_eq!(saved.len(), 1);
        let after = actual_quota(&f);
        assert!(after.0 > before.0);
        u::close_reading(&mut f.app).unwrap();
        f.activate("history-show");
        f.settle();
        let expected = format!(
            "処理後の保持容量　{} / {} bytes（自動削除なし）",
            after.0, after.1
        );
        assert!(
            f.text.contains(&expected),
            "current retained capacity not painted; {}",
            f.diagnostics()
        );
        assert_eq!(actual_quota(&f), after);
        assert_eq!(f.trials(), saved);
        f.no_processing_since(0, 0);
    }

    #[test]
    fn uq04_failed_terminal_retained_capacity_and_io_reason_survive_close_and_reopen() {
        let mut f = Fixture::new(true, false);
        f.choose(&wav());
        h::install(&mut f.app, None, Fault::TerminalSaveOnce);
        f.activate("history-save-analyze");
        f.settle();
        let before = h::probe(&f.app);
        let pending = before
            .retained
            .clone()
            .expect("FIXTURE: actual terminal fault not reached");
        let quota = actual_quota(&f);
        let objects = inventory(&f.root.join("data/audio-history"));
        u::close_reading(&mut f.app).unwrap();
        f.activate("history-show");
        f.settle();
        let expected = format!(
            "処理後の保持容量　{} / {} bytes（自動削除なし）",
            quota.0, quota.1
        );
        assert!(
            f.text.contains(&expected),
            "failed operation capacity not current; {}",
            f.diagnostics()
        );
        assert!(
            f.text
                .contains("読み書きに失敗しました。保存先の空き容量と権限を確認してください。"),
            "I/O failure reason lost after close; {}",
            f.diagnostics()
        );
        assert_eq!(inventory(&f.root.join("data/audio-history")), objects);
        assert_eq!(actual_quota(&f), quota);
        assert_eq!(h::probe(&f.app).retained, Some(pending));
        f.no_processing_since(before.analyses, before.decodes);
    }

    mod r3_addendum {
        use super::*;
        use std::sync::atomic::AtomicBool;
        use wordweave5::audio_history::jobs::InterruptedChoice;
        use wordweave5::audio_history::{RecordedAt, RunId};

        #[test]
        fn ur02_running_save_retry_never_starts_analysis_and_remains_resolvable() {
            let mut f = Fixture::new(true, false);
            f.choose(&wav());
            u::fail_running_save_once(&mut f.app);
            f.activate("history-save-analyze");
            f.settle();
            let before = h::probe(&f.app);
            assert_eq!(before.analyses, 0);
            let trials = f.trials();
            assert_eq!(trials.len(), 1);
            assert!(trials[0].runs.is_empty());
            u::close_reading(&mut f.app).unwrap();
            f.activate("history-show");
            f.activate("history-retry-save");
            f.settle();
            let running = f.trials();
            assert_eq!(running[0].runs.len(), 1);
            assert_eq!(running[0].runs[0].1, AnalysisRunState::Running);
            f.no_processing_since(0, before.decodes);
            f.activate("history-interrupted");
            f.settle();
            f.inspect_run(&running[0].id, &running[0].runs[0].0);
            f.activate("history-keep-pending");
            assert_eq!(f.trials(), running);
            f.activate("history-interrupted");
            f.settle();
            f.inspect_run(&running[0].id, &running[0].runs[0].0);
            f.activate("history-interrupt");
            f.settle();
            let after = f.trials();
            assert_eq!(after[0].id, running[0].id);
            assert_eq!(after[0].runs[0].0, running[0].runs[0].0);
            assert_eq!(after[0].runs[0].1, AnalysisRunState::Interrupted);
            assert_eq!(after[0].original, running[0].original);
            f.no_processing_since(0, before.decodes);
        }

        #[test]
        fn uq01_projected_80_percent_warns_before_retained_reaches_threshold() {
            // Pure threshold oracle, joined with UQ03/04 real storage/display tests.
            // No large file, allocation, quota override or synthetic observation.
            assert!(!u::projected_warning(799, 0, 1000));
            assert!(!u::projected_warning(700, 99, 1000));
            assert!(u::projected_warning(700, 100, 1000));
            assert!(u::projected_warning(700, 101, 1000));
            assert!(u::projected_warning(800, 0, 1000));
            assert!(u::projected_warning(1000, 0, 1000));
            assert!(!u::projected_warning(0, 0, 2 * 1024 * 1024 * 1024));
        }

        #[test]
        fn uq02_projected_threshold_avoids_integer_overflow_and_rounding_down() {
            assert!(!u::projected_warning(799, 1, 1001)); // 800/1001 < 80%
            assert!(u::projected_warning(800, 1, 1001));
            let threshold = ((u64::MAX as u128 * 4 + 4) / 5) as u64;
            assert!(!u::projected_warning(threshold - 1, 0, u64::MAX));
            assert!(u::projected_warning(threshold - 1, 1, u64::MAX));
            assert!(u::projected_warning(u64::MAX - 1, 2, u64::MAX));
        }

        #[test]
        fn ur04_restored_running_is_discoverable_without_previous_expected_state() {
            let mut f = Fixture::new(true, false);
            let (trial, run) = f.seed_running_from_saved();
            f.reopen_history();
            let saved = f.trials();
            let backup = f.root.join("synthetic-history-backup");
            f.app.export_backup_to(&backup).unwrap();
            f.app.prepare_restore_from(backup).unwrap();
            for _ in 0..3 {
                f.frame(vec![]);
            }
            let (yes, _) = f
                .ctx
                .data(|d| {
                    d.get_temp::<(egui::Id, egui::Id)>(egui::Id::new("backup-confirm-action-ids"))
                })
                .expect("actual backup confirmation");
            f.ctx.memory_mut(|m| m.request_focus(yes));
            f.frame(vec![key_event(egui::Key::Enter, true, false)]);
            f.frame(vec![key_event(egui::Key::Enter, false, false)]);
            assert!(
                f.app.backup_restore.is_none(),
                "real restore did not finish"
            );
            assert!(!u::has_expected(&f.app));
            assert_eq!(f.trials(), saved);
            f.activate("history-show");
            f.activate("history-interrupted");
            f.settle();
            f.inspect_run(&trial, &run);
            f.activate("history-keep-pending");
            assert_eq!(f.trials(), saved);
            f.no_processing_since(0, 0);
        }

        #[test]
        fn ur05_external_terminal_change_rejects_old_confirmation_and_preserves_new_target() {
            let mut f = Fixture::new(true, false);
            let (trial, run) = f.seed_running_from_saved();
            f.reopen_history();
            f.activate("history-show");
            f.activate("history-interrupted");
            f.settle();
            f.inspect_run(&trial, &run);
            {
                let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
                let trial_id = TrialId::parse(&trial).unwrap();
                let run_id = RunId::parse(&run).unwrap();
                let plan = worker.inspect_interrupted(&trial_id, &run_id).unwrap();
                let resolution = worker
                    .confirm_interrupted(
                        plan,
                        InterruptedChoice::ConfirmInterrupted,
                        RecordedAt {
                            utc_millis: chrono::Utc::now().timestamp_millis(),
                            offset_minutes: 0,
                        },
                    )
                    .unwrap();
                let result = worker.resolve_interrupted(
                    &trial_id,
                    &run_id,
                    &resolution,
                    &AtomicBool::new(false),
                );
                assert!(
                    matches!(
                        result.outcome,
                        wordweave5::audio_history::jobs::PersistOutcome::Committed(_)
                    ),
                    "FIXTURE: external terminal was not committed"
                );
            }
            let external = f.trials();
            assert_eq!(external[0].runs[0].1, AnalysisRunState::Interrupted);
            let bytes = inventory(&f.root.join("data/audio-history"));
            f.activate("history-interrupt");
            f.settle();
            assert!(
                f.text.contains("競合") || f.text.contains("変わりました"),
                "{}",
                f.diagnostics()
            );
            assert_eq!(f.trials(), external);
            assert_eq!(inventory(&f.root.join("data/audio-history")), bytes);
            f.activate("history-interrupted");
            f.settle();
            assert!(u::run_controls(&f.ctx)
                .iter()
                .all(|(_, t, r)| t != &trial || r != &run));
            f.no_processing_since(0, 0);
        }
    }
}

#[path = "history_recovery_approval_tests.rs"]
mod recovery_approval;

#[cfg(debug_assertions)]
mod saved_advice_ui {
    mod history_compare_journey;

    use super::super::audio_history_ui::test_support as browse;
    use super::*;
    use wordweave5::audio_history::jobs::{HistoryWorker, SavedTrial};
    use wordweave5::audio_history::{AdviceRunState, AdviceView, SendCertainty, TrialId};

    const PREPARE: &str = "history-advice-prepare";
    const SEND: &str = "history-advice-send";
    const CANCEL: &str = "history-advice-cancel";
    const PLAY: &str = "history-advice-play";

    fn fixture(reply: Reply, reference: Option<String>) -> Fixture {
        let mut f = Fixture::with_reply(true, false, reference, reply);
        h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
        f
    }
    fn saved(f: &Fixture, index: usize) -> SavedTrial {
        HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
            .unwrap()
            .load_saved(&TrialId::parse(&f.trials()[index].id).unwrap())
            .unwrap()
    }
    fn advice(f: &Fixture, target: &SavedTrial) -> Vec<AdviceView> {
        let store = f.app.storage.as_ref().unwrap();
        let current = HistoryWorker::for_store(store)
            .unwrap()
            .load_saved(target.trial_id())
            .unwrap();
        let reader = HistoryReader::new(store);
        current
            .trial()
            .advice
            .keys()
            .map(|id| reader.read_advice(current.trial(), id).unwrap())
            .collect()
    }
    fn local_records(f: &Fixture) -> serde_json::Value {
        serde_json::Value::Array(
            f.trials()
                .into_iter()
                .map(|t| serde_json::json!([t.id, t.original, t.reference, t.runs]))
                .collect(),
        )
    }
    fn posts(f: &Fixture, n: usize) {
        assert_eq!(f.wire.count(), n);
        assert_eq!(h::probe(&f.app).posts, Some(n));
    }
    fn browse_settled(f: &Fixture) -> bool {
        let state = browse::browse(&f.app);
        !state.outstanding
            && state.applied_serial == Some(state.requested_serial)
            && state.joined_count == state.starts
    }
    fn prepare_in_current_view(f: &mut Fixture) {
        // Qwen's local detail toggle does not open the history browser. Only
        // that never-started path may prepare without a reader adoption.
        // The reopened browser must still adopt and join its current read.
        // Both paths retain one original 10-second preparation budget.
        let end = Instant::now() + Duration::from_secs(10);
        let state = browse::browse(&f.app);
        let dialog_without_reader = f.app.qwen_dialog.is_some()
            && state.starts == 0
            && state.joined_count == 0
            && state.adoptions == 0
            && state.requested_serial == 0
            && state.applied_serial.is_none()
            && !state.outstanding;
        if dialog_without_reader {
            assert!(
                f.control(PREPARE).enabled,
                "local-dialog preparation is disabled"
            );
        } else {
            f.wait_until(end, |f| {
                browse_settled(f)
                    && u::controls(&f.ctx)
                        .iter()
                        .any(|c| c.key == PREPARE && c.enabled)
            });
        }
        click(f, PREPARE);
        f.wait_until(end, |f| {
            h::preview(&f.app).is_some() && !h::probe(&f.app).worker
        });
    }
    // Actual pointer wheel and two input frames. No request_focus, synthetic Response, or direct action.
    fn visible(f: &mut Fixture, key: &str) -> Control {
        for _ in 0..80 {
            f.frame(vec![]);
            let c = f.control(key);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
            if c.clip.contains_rect(c.rect) && screen.contains_rect(c.rect) {
                return c;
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
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        panic!("real scrolling did not expose {key}: {}", f.diagnostics());
    }
    fn click(f: &mut Fixture, key: &str) {
        let c = visible(f, key);
        assert!(c.enabled);
        for pressed in [true, false] {
            f.frame(vec![
                egui::Event::PointerMoved(c.rect.center()),
                egui::Event::PointerButton {
                    pos: c.rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        f.frame(vec![]);
    }
    fn save_local(f: &mut Fixture, analyze: bool) -> SavedTrial {
        let original = wav();
        let path = f.choose(&original);
        fs::write(path, b"replaced-after-selection").unwrap();
        click(
            f,
            if analyze {
                "history-save-analyze"
            } else {
                "history-save"
            },
        );
        f.settle();
        let target = saved(f, 0);
        assert_eq!(f.trials()[0].original, original);
        assert_eq!(f.trials()[0].runs.len(), usize::from(analyze));
        posts(f, 0);
        target
    }
    fn prepare(f: &mut Fixture) -> wordweave5::qwen_reading::PreparedId {
        click(f, "history-show");
        prepare_in_current_view(f);
        let id = h::preview(&f.app).unwrap().id;
        f.frame(vec![]); // First presentation is not itself permission; inspect the following frame.
        assert!(f.control(SEND).enabled);
        id
    }

    #[test]
    fn bu01_actual_pointer_save_confirm_separate_send_preserves_fixed_input() {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let target = save_local(&mut f, true);
        let before = local_records(&f);
        let id = prepare(&mut f);
        for _ in 0..4 {
            f.frame(vec![]);
            posts(&f, 0);
            assert_eq!(h::preview(&f.app).unwrap().id, id);
        }
        for label in [
            "Alibaba Cloud",
            "qwen3.8-omni-flash",
            "medium",
            "今回の音声と英文を送信",
            "試行",
        ] {
            assert!(f.text.contains(label), "confirmation disclosure: {label}");
        }
        assert!(f.text.contains(wire_fixture::REFERENCE));
        assert!(!f.text.contains(wire_fixture::HOST));
        assert!(!f.text.contains("この評価画面のみ"));
        assert!(f.control(PLAY).enabled); // No hardware activation in this suite.
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        f.wire.assert_request(0, wire_fixture::HOST, &wav());
        let runs = advice(&f, &target);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.state, AdviceRunState::Assessed);
        assert_eq!(runs[0].run.send, SendCertainty::ResponseReceived);
        assert!(runs[0].result.is_some());
        assert_eq!(local_records(&f), before);
        assert!(f.app.send_saved_advice(id, &target).is_err()); // Replay is a negative seam, never positive UI evidence.
        posts(&f, 1);
    }

    #[test]
    fn bu02_tab_send_requires_fresh_press_and_repeat_never_reuses_permission() {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let target = save_local(&mut f, false); // Local-analysis success is not a prerequisite.
        let first_id = prepare(&mut f);
        f.tab_to(SEND); // Existing traversal uses actual Tab, never request_focus.
        posts(&f, 0);
        f.frame(vec![key_event(egui::Key::Enter, true, false)]);
        for _ in 0..4 {
            f.frame(vec![key_event(egui::Key::Enter, true, true)]);
        }
        f.frame(vec![key_event(egui::Key::Enter, false, false)]);
        f.settle();
        posts(&f, 1);
        let first = advice(&f, &target)[0].run.id.clone();
        prepare_in_current_view(&mut f);
        assert_ne!(h::preview(&f.app).unwrap().id, first_id);
        for _ in 0..3 {
            f.frame(vec![key_event(egui::Key::Enter, true, true)]);
            posts(&f, 1);
        }
        f.frame(vec![key_event(egui::Key::Enter, false, false)]);
        f.tab_to(SEND);
        f.frame(vec![key_event(egui::Key::Space, true, false)]);
        f.frame(vec![key_event(egui::Key::Space, false, false)]);
        f.settle();
        posts(&f, 2);
        let runs = advice(&f, &target);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs.iter().filter(|r| r.run.id == first).count(), 1);
        assert!(runs.iter().all(|r| r.result.is_some()));
    }

    #[test]
    fn bu03_same_frame_viewport_escape_precedes_pointer_send() {
        // Escape is a real modal-close gesture. X must preserve cancel/close precedence in host dispatch.
        let mut f = fixture(Reply::Pending, None);
        let target = save_local(&mut f, false);
        prepare(&mut f);
        let c = visible(&mut f, SEND);
        f.frame(vec![
            egui::Event::PointerMoved(c.rect.center()),
            egui::Event::PointerButton {
                pos: c.rect.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        f.frame(vec![
            egui::Event::PointerButton {
                pos: c.rect.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
            key_event(egui::Key::Escape, true, false),
        ]);
        f.frame(vec![key_event(egui::Key::Escape, false, false)]);
        assert!(
            f.app.qwen_dialog.is_some(),
            "Escape cancels confirmation only; original dialog must remain"
        );
        f.settle();
        posts(&f, 0);
        assert!(h::preview(&f.app).is_none());
        assert!(advice(&f, &target).is_empty());
    }

    #[test]
    fn bu04_unsaved_result_reopen_and_real_retry_only_saves_same_run() {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let target = save_local(&mut f, true);
        let local = local_records(&f);
        prepare(&mut f);
        h::install(&mut f.app, None, Fault::TerminalSaveOnce);
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        let before = h::probe(&f.app);
        let retained = before.retained.clone().expect("real terminal save failed");
        u::close_reading(&mut f.app).unwrap();
        f.frame(vec![]);
        click(&mut f, "history-show");
        assert!(f.text.contains("未保存"));
        f.tab_to("history-retry-save");
        f.frame(vec![key_event(egui::Key::Enter, true, false)]);
        f.frame(vec![key_event(egui::Key::Enter, false, false)]);
        // Retry changes the root and starts a real history read after the save
        // worker joins. Ready is checked only after that read also joins and
        // its current serial is adopted, within the original settle timeout.
        f.wait(|f| !h::probe(&f.app).worker && browse_settled(f));
        posts(&f, 1);
        let after = h::probe(&f.app);
        assert_eq!(after.analyses, before.analyses);
        assert_eq!(after.decodes, before.decodes);
        assert!(after.retained.is_none());
        let runs = advice(&f, &target);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.id.as_str(), retained.run);
        let raw = HistoryReader::new(f.app.storage.as_ref().unwrap())
            .read_original(runs[0].run.result.as_ref().unwrap())
            .unwrap();
        assert_eq!(raw, retained.report);
        assert_eq!(local_records(&f), local);
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            super::super::backup_ui::RestoreRuntimeDecision::Ready
        ));
    }

    #[test]
    fn bu05_switch_display_while_completion_waits_saves_only_original_trial() {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let first = save_local(&mut f, false);
        let mut another = wav();
        *another.last_mut().unwrap() = 1;
        f.choose(&another);
        click(&mut f, "history-save");
        f.settle();
        let second_id = f
            .trials()
            .into_iter()
            .find(|t| t.id != first.trial_id().as_str())
            .unwrap()
            .id;
        let second = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
            .unwrap()
            .load_saved(&TrialId::parse(&second_id).unwrap())
            .unwrap();
        u::select_saved(&mut f.app, first.clone()); // Real selection handler; X signature is () and must not invalidate active input.
        prepare(&mut f);
        let (entered, rx) = mpsc::channel();
        let (release, released) = mpsc::channel();
        h::install(
            &mut f.app,
            Some(Gate {
                phase: Phase::CompletionSent,
                entered,
                release: released,
            }),
            Fault::None,
        );
        click(&mut f, SEND);
        f.wait(|_| rx.try_recv().is_ok());
        let generation = h::probe(&f.app).generation;
        u::select_saved(&mut f.app, second.clone());
        assert_eq!(
            h::probe(&f.app).generation,
            generation,
            "display choice is not input invalidation"
        );
        release.send(()).unwrap();
        f.settle();
        posts(&f, 1);
        assert_eq!(advice(&f, &first).len(), 1);
        assert!(advice(&f, &first)[0].result.is_some());
        assert!(advice(&f, &second).is_empty());
    }

    #[test]
    fn bu06_narrow_zoom_long_reference_keeps_cancel_play_send_reachable_without_post() {
        for (width, zoom) in [(1120., 1.), (480., 1.), (480., 1.5), (1120., 2.)] {
            let reference = format!(
                "{} END_OF_FIXED_REFERENCE",
                "Synthetic reading text remains fixed. ".repeat(30)
            );
            let mut f = fixture(Reply::Pending, Some(reference.clone()));
            f.size.x = width;
            f.zoom = zoom;
            save_local(&mut f, false);
            prepare(&mut f);
            assert_eq!(h::preview(&f.app).unwrap().reference, reference);
            for key in [PLAY, SEND, CANCEL] {
                f.tab_to(key);
                let c = visible(&mut f, key);
                assert!(c.clip.contains_rect(c.rect));
                assert!(c.rect.right() <= f.size.x + 1.);
            }
            f.tab_to(CANCEL);
            f.frame(vec![key_event(egui::Key::Enter, true, false)]);
            f.frame(vec![key_event(egui::Key::Enter, false, false)]);
            posts(&f, 0);
            assert!(h::preview(&f.app).is_none());
        }
    }
    fn visit_text(
        shape: &egui::Shape,
        clip: egui::Rect,
        visit: &mut impl FnMut(&egui::epaint::TextShape, egui::Rect),
    ) {
        match shape {
            egui::Shape::Text(text) => visit(text, clip),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit_text(shape, clip, visit);
                }
            }
            _ => {}
        }
    }
    fn assert_control_ink_centered(f: &mut Fixture, key: &str, label: &str) {
        visible(f, key);
        let output = f.frame_capture(vec![]);
        let control = f.control(key);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
        let mut found = 0;
        for clipped in &output.shapes {
            visit_text(
                &clipped.shape,
                clipped.clip_rect.intersect(screen),
                &mut |text, clip| {
                    if text.galley.text() != label {
                        return;
                    }
                    let ink = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                    if !control.rect.contains(ink.center()) {
                        return;
                    }
                    assert!(ink.is_finite() && ink.is_positive());
                    assert!(clip.contains_rect(ink) && control.rect.contains_rect(ink));
                    let tolerance = 1.0 / f.ctx.pixels_per_point();
                    assert!((ink.center().x - control.rect.center().x).abs() <= tolerance);
                    assert!((ink.center().y - control.rect.center().y).abs() <= tolerance);
                    found += 1;
                },
            );
        }
        assert_eq!(
            found, 1,
            "exactly one painted action label, with real glyph ink centered"
        );
    }
    fn all_reference_rows_reachable(f: &mut Fixture, reference: &str) {
        // Start at top of the actual modal scroll area; scroll through it with actual pointer wheel.
        let body = f
            .ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("qwen-body")))
            .unwrap();
        f.frame(vec![
            egui::Event::PointerMoved(body.center()),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., 10000.),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let mut seen = std::collections::BTreeSet::new();
        let mut total = None;
        for _ in 0..100 {
            let output = f.frame_capture(vec![]);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, f.size);
            for clipped in &output.shapes {
                visit_text(
                    &clipped.shape,
                    clipped.clip_rect.intersect(screen),
                    &mut |text, clip| {
                        if text.galley.text() != reference {
                            return;
                        }
                        if let Some(expected) = total {
                            assert_eq!(
                                text.galley.rows.len(),
                                expected,
                                "scrolling must not alter fixed text layout"
                            );
                        }
                        total = Some(text.galley.rows.len());
                        for (index, row) in text.galley.rows.iter().enumerate() {
                            if clip.contains_rect(row.rect.translate(text.pos.to_vec2())) {
                                seen.insert(index);
                            }
                        }
                    },
                );
            }
            if total.is_some_and(|n| n > 1 && seen.len() == n) {
                return;
            }
            let body = f
                .ctx
                .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("qwen-body")))
                .unwrap();
            f.frame(vec![
                egui::Event::PointerMoved(body.center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -80.),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        panic!(
            "not every fixed-reference row became fully visible: seen={} total={total:?}",
            seen.len()
        );
    }
    #[test]
    fn bu07_fixed_reference_entirely_visible_and_action_ink_centered_at_supported_scales() {
        for (width, zoom) in [(1120., 1.), (480., 1.), (480., 1.5), (1120., 2.)] {
            let reference = (0..30)
                .map(|n| format!("Sentence {n:03}: synthetic text remains fixed and readable. "))
                .collect::<String>();
            let mut f = fixture(Reply::Pending, Some(reference.clone()));
            f.size.x = width;
            f.zoom = zoom;
            save_local(&mut f, false);
            prepare(&mut f);
            all_reference_rows_reachable(&mut f, &reference);
            for (key, label) in [
                (PLAY, "送信する音声を再生"),
                (SEND, "今回の音声と英文を送信"),
                (CANCEL, "送信確認を取り消す"),
            ] {
                assert_control_ink_centered(&mut f, key, label);
            }
            posts(&f, 0);
            click(&mut f, CANCEL);
            assert!(h::preview(&f.app).is_none());
        }
    }
    #[test]
    fn bu08_three_assessments_and_network_failure_reopen_without_invented_metadata() {
        const MISMATCH: &str = r#"{"assessment":"reference_mismatch","heard_text":"Different synthetic words.","summary":"読む英文が異なる。","strengths":[],"improvements":[],"unassessable_reason":null}"#;
        for (reply, state, label, result) in [
            (
                Reply::Feedback(wire_fixture::ASSESSED),
                AdviceRunState::Assessed,
                "評価済み",
                true,
            ),
            (
                Reply::Feedback(wire_fixture::UNASSESSABLE),
                AdviceRunState::Unassessable,
                "評価不能",
                true,
            ),
            (
                Reply::Feedback(MISMATCH),
                AdviceRunState::ReferenceMismatch,
                "参照英文と不一致",
                true,
            ),
            (
                Reply::Network,
                AdviceRunState::Failed,
                "送信された可能性があります",
                false,
            ),
        ] {
            let mut f = fixture(reply, None);
            let target = save_local(&mut f, true);
            let local = local_records(&f);
            prepare(&mut f);
            click(&mut f, SEND);
            f.settle();
            posts(&f, 1);
            let runs = advice(&f, &target);
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].run.state, state);
            assert_eq!(runs[0].result.is_some(), result);
            let run = runs[0].run.clone();
            u::close_reading(&mut f.app).unwrap();
            f.reopen_history();
            h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
            let reopened = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
                .unwrap()
                .load_saved(target.trial_id())
                .unwrap();
            u::select_saved(&mut f.app, reopened);
            click(&mut f, "history-show");
            assert!(
                f.text.contains(label),
                "missing stored result class: {label}"
            );
            if result {
                assert!(f.text.contains("返却モデル") && f.text.contains("返却された推論強度"));
                assert!(f.text.matches("未取得").count() >= 2);
            }
            assert_eq!(advice(&f, &target)[0].run, run);
            assert_eq!(local_records(&f), local);
            assert_eq!(f.wire.count(), 1); // New host observer starts at zero; wire is cumulative.
            assert_eq!(h::probe(&f.app).posts, Some(0));
            assert_eq!(h::probe(&f.app).analyses, 0);
            assert_eq!(h::probe(&f.app).decodes, 0);
        }
    }

    #[test]
    fn bu09_reopened_advice_sending_keep_pending_then_explicit_interrupted_never_sends() {
        use wordweave5::audio_history::jobs::JobControl;
        use wordweave5::qwen_reading::saved::AdviceContext;
        let mut f = fixture(Reply::Pending, None);
        let target = save_local(&mut f, true);
        let local = local_records(&f);
        let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
        let context = AdviceContext {
            input_generation: 1,
            connection_generation: 1,
            editing: false,
        };
        let control = JobControl::new(901, 0);
        let mut prepared = worker
            .prepare_advice(&target, &control, context, f.store.clone(), f.wire.clone())
            .unwrap_or_else(|_| panic!("fixture: prepare saved advice"));
        let id = prepared.prepared.preview().unwrap().id;
        let claim = prepared
            .prepared
            .claim_advice(id, &target, context)
            .unwrap();
        let started = worker
            .begin_advice(claim, &control)
            .unwrap_or_else(|_| panic!("fixture: Sending commit"));
        let run = started.run().clone();
        drop(started);
        drop(worker); // Deliberately no dispatch; reopening still must show unknown send status.
        f.reopen_history();
        h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
        let disk = inventory(&f.root.join("data/audio-history"));
        click(&mut f, "history-show");
        click(&mut f, "history-interrupted");
        f.settle();
        assert!(f.text.contains("送信・結果不明"));
        let inspect = u::controls(&f.ctx)
            .into_iter()
            .find(|c| c.key == "history-inspect" || c.key == "history-inspect-recovery")
            .unwrap();
        click(&mut f, inspect.key);
        f.settle();
        assert!(f.text.contains(run.id.as_str()));
        click(&mut f, "history-keep-pending");
        assert_eq!(inventory(&f.root.join("data/audio-history")), disk);
        click(&mut f, "history-interrupted");
        f.settle();
        let inspect = u::controls(&f.ctx)
            .into_iter()
            .find(|c| c.key == "history-inspect" || c.key == "history-inspect-recovery")
            .unwrap();
        click(&mut f, inspect.key);
        f.settle();
        assert!(f.text.contains("送信された可能性"));
        click(&mut f, "history-interrupt");
        f.settle();
        let runs = advice(&f, &target);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.id, run.id);
        assert_eq!(runs[0].run.state, AdviceRunState::Interrupted);
        assert_eq!(runs[0].run.send, SendCertainty::MayHaveBeenSent);
        assert!(runs[0].result.is_none());
        assert_eq!(local_records(&f), local);
        posts(&f, 0);
        assert_eq!(h::probe(&f.app).analyses, 0);
        assert_eq!(h::probe(&f.app).decodes, 0);
    }
    fn association_recovery_case(payload_missing: bool) {
        use wordweave5::audio_history::jobs::JobControl;
        use wordweave5::audio_history::*;
        use wordweave5::qwen_reading::saved::AdviceContext;
        use wordweave5::store::ProgressHistoryHead;
        struct Stop {
            at: HistoryCheckpoint,
            hit: std::sync::atomic::AtomicBool,
        }
        impl HistoryFaults for Stop {
            fn check(&self, p: HistoryCheckpoint) -> Result<(), HistoryError> {
                if p == self.at {
                    self.hit.store(true, Ordering::SeqCst);
                    return Err(HistoryError {
                        kind: HistoryErrorKind::Io,
                    });
                }
                Ok(())
            }
        }
        let mut f = fixture(Reply::Pending, None);
        let original = save_local(&mut f, true);
        let local = local_records(&f);
        let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
        let context = AdviceContext {
            input_generation: 1,
            connection_generation: 1,
            editing: false,
        };
        let control = JobControl::new(902, 0);
        let mut p = worker
            .prepare_advice(
                &original,
                &control,
                context,
                f.store.clone(),
                f.wire.clone(),
            )
            .unwrap_or_else(|_| panic!("fixture prepare"));
        let id = p.prepared.preview().unwrap().id;
        let claim = p.prepared.claim_advice(id, &original, context).unwrap();
        let started = worker
            .begin_advice(claim, &control)
            .unwrap_or_else(|_| panic!("fixture Sending"));
        let target = started.saved().clone();
        let mut run = started.run().clone();
        drop(started);
        drop(worker); // No dispatch: explicit synthetic writer payload, total POST0.
        let payload=serde_json::to_vec(&serde_json::json!({
            "schema_version":1,"assessment":"assessed","heard_text":wire_fixture::REFERENCE,
            "summary":"Synthetic association recovery result","strengths":[],"improvements":[],
            "unassessable_reason":null,"requested_model":"qwen3.8-omni-flash","requested_effort":"medium",
            "actual_model":null,"actual_effort":null,"usage":null
        })).unwrap();
        let blob = BlobRef {
            sha256: Sha256::parse(&wordweave5::assets::sha256(&payload).unwrap()).unwrap(),
            bytes: payload.len() as u64,
        };
        assert!(HistoryReader::new(f.app.storage.as_ref().unwrap())
            .read_original(&blob)
            .is_err());
        run.state = AdviceRunState::Assessed;
        run.send = SendCertainty::ResponseReceived;
        run.ended_at = Some(RecordedAt {
            utc_millis: run.started_at.utc_millis + 1000,
            offset_minutes: run.started_at.offset_minutes,
        });
        run.result = Some(blob.clone());
        let request = FrozenHistoryRequest::new(
            HistoryMutation::CompleteAdviceRun {
                target: target.target().clone(),
                run: run.clone(),
            },
            vec![Arc::<[u8]>::from(payload.clone())],
        )
        .unwrap();
        let operation = OperationId::parse("33333333-3333-4333-8333-000000000b10").unwrap();
        let stop = Stop {
            at: if payload_missing {
                HistoryCheckpoint::AfterIntent
            } else {
                HistoryCheckpoint::AfterObject { index: 0 }
            },
            hit: std::sync::atomic::AtomicBool::new(false),
        };
        {
            let mut writer = HistoryWriter::with_faults(
                f.app.storage.as_mut().unwrap(),
                &ProgressHistoryHead,
                HistoryQuota::v1(),
                &stop,
            )
            .unwrap();
            let prepared = writer.prepare(operation.clone(), Some(target.root()), &request);
            if payload_missing {
                assert!(matches!(
                    prepared,
                    Err(HistoryError {
                        kind: HistoryErrorKind::Io
                    })
                ));
            } else {
                let prepared = match prepared.unwrap() {
                    PrepareOutcome::Ready(p) => p,
                    _ => panic!("new operation"),
                };
                assert!(matches!(
                    writer.publish(&prepared),
                    Err(HistoryError {
                        kind: HistoryErrorKind::Io
                    })
                ));
            }
        }
        assert!(stop.hit.load(Ordering::SeqCst));
        assert_eq!(
            ProgressHistoryHead
                .read_current(f.app.storage.as_ref().unwrap())
                .unwrap(),
            Some(target.root().clone())
        );
        let actual = HistoryReader::new(f.app.storage.as_ref().unwrap()).read_original(&blob);
        if payload_missing {
            assert!(actual.is_err());
        } else {
            assert_eq!(actual.unwrap(), payload);
        }
        posts(&f, 0);
        f.reopen_history();
        h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
        let mut worker = HistoryWorker::for_store(f.app.storage.as_ref().unwrap()).unwrap();
        let plan = worker
            .inspect_interrupted(target.trial_id(), &run.id)
            .unwrap();
        let candidate = plan
            .candidates()
            .iter()
            .find(|c| c.operation == operation)
            .unwrap();
        assert_eq!(
            candidate.state,
            if payload_missing {
                RecoveryState::PayloadMissing
            } else {
                RecoveryState::AssociationReady
            }
        );
        assert!(
            !candidate.missing.is_empty(),
            "both cases have missing objects"
        );
        assert_eq!(candidate.missing.contains(&blob), payload_missing);
        assert_eq!(plan.candidate_run(&operation), Some(&run.id));
        drop(worker);
        let disk = inventory(&f.root.join("data/audio-history"));
        click(&mut f, "history-show");
        click(&mut f, "history-interrupted");
        f.settle();
        let inspect = u::controls(&f.ctx)
            .into_iter()
            .find(|c| c.key == "history-inspect" || c.key == "history-inspect-recovery")
            .unwrap();
        click(&mut f, inspect.key);
        f.settle();
        assert!(f.text.contains(operation.as_str()) && f.text.contains(run.id.as_str()));
        assert_eq!(
            inventory(&f.root.join("data/audio-history")),
            disk,
            "inspection never repairs silently"
        );
        let button = f.control("history-recover-run");
        if payload_missing {
            assert!(!button.enabled, "external result cannot be regenerated");
            assert!(f.text.contains("同一の結果データが必要"));
            click(&mut f, "history-keep-pending");
            f.settle();
            assert_eq!(inventory(&f.root.join("data/audio-history")), disk);
            let actual = advice(&f, &target);
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0].run.state, AdviceRunState::Sending);
            assert!(actual[0].result.is_none());
        } else {
            assert!(button.enabled,"AssociationReady has its result: missing internal run/trial/root must not block explicit recovery");
            assert!(!f.text.contains("同一の結果データが必要"));
            assert!(!f.text.contains("この候補は適用できません"));
            click(&mut f, "history-recover-run");
            f.settle();
            let actual = advice(&f, &target);
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0].run, run);
            assert_eq!(
                HistoryReader::new(f.app.storage.as_ref().unwrap())
                    .read_original(&blob)
                    .unwrap(),
                payload
            );
        }
        let current = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
            .unwrap()
            .load_saved(target.trial_id())
            .unwrap();
        let evidence = &current.trial().match_evidence;
        assert_eq!(
            evidence.len(),
            target.trial().match_evidence.len() + usize::from(!payload_missing)
        );
        assert!(target
            .trial()
            .match_evidence
            .iter()
            .all(|old| evidence.contains(old)));
        assert_eq!(
            evidence
                .iter()
                .filter(|e| matches!(e,MatchEvidence::AiAssessed{run:id} if id==&run.id))
                .count(),
            usize::from(!payload_missing)
        );
        assert_eq!(local_records(&f), local);
        posts(&f, 0);
        assert_eq!(h::probe(&f.app).decodes, 0);
        assert_eq!(h::probe(&f.app).analyses, 0);
        if !payload_missing {
            let root = HistoryReader::new(f.app.storage.as_ref().unwrap())
                .read_snapshot(Some(current.root()))
                .root
                .unwrap();
            assert!(root.receipts.contains_key(&operation));
            f.reopen_history();
            h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
            assert_eq!(advice(&f, &target)[0].run, run);
            posts(&f, 0);
        }
    }
    #[test]
    fn bu10_association_ready_missing_internal_objects_recovers_result_and_one_evidence() {
        association_recovery_case(false);
    }
    #[test]
    fn bu11_payload_missing_remains_disabled_and_pending_without_evidence() {
        association_recovery_case(true);
    }

    #[test]
    fn bu12_completed_saved_path_backup_restore_preserves_root_evidence_and_all_object_bytes_without_post(
    ) {
        use wordweave5::audio_history::MatchEvidence;
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let target = save_local(&mut f, true);
        prepare(&mut f);
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        f.reopen_history();
        h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
        let storage = f.app.storage.as_ref().unwrap();
        let current = HistoryWorker::for_store(storage)
            .unwrap()
            .load_saved(target.trial_id())
            .unwrap();
        let run = advice(&f, &target)[0].run.clone();
        assert_eq!(
            current
                .trial()
                .match_evidence
                .iter()
                .filter(|e| matches!(e,MatchEvidence::AiAssessed{run:id} if id==&run.id))
                .count(),
            1
        );
        let source_trial = current.trial().clone();
        let reader = HistoryReader::new(storage);
        let expected: Vec<_> = reader
            .verify_closure(current.root())
            .unwrap()
            .objects
            .into_iter()
            .map(|b| {
                let bytes = reader.read_original(&b).unwrap();
                (b, bytes)
            })
            .collect();
        let backup = f.root.join("bu12-evaluated-backup");
        f.app.export_backup_to(&backup).unwrap();
        let restored = wordweave5::store::Storage::at(f.root.join("bu12-restored")).unwrap();
        let initial = wordweave5::store::Progress::default();
        let plan = wordweave5::backup::prepare(backup)
            .unwrap()
            .preview(&restored, &initial)
            .unwrap();
        let (_, progress) = plan.restore(&restored, &initial).unwrap();
        assert_eq!(progress.audio_history.as_ref(), Some(current.root()));
        let saved = HistoryWorker::for_store(&restored)
            .unwrap()
            .load_saved(target.trial_id())
            .unwrap();
        assert_eq!(saved.trial(), &source_trial);
        let reader = HistoryReader::new(&restored);
        for (blob, bytes) in expected {
            assert_eq!(reader.read_original(&blob).unwrap(), bytes);
        }
        assert_eq!(reader.read_advice(saved.trial(), &run.id).unwrap().run, run);
        assert_eq!(f.wire.count(), 1);
        assert_eq!(h::probe(&f.app).posts, Some(0));
        assert_eq!(h::probe(&f.app).decodes, 0);
        assert_eq!(h::probe(&f.app).analyses, 0);
        drop(restored);
    }
    #[test]
    fn bu13_secret_reflection_is_failed_without_payload_or_leak_in_display_history_and_backup() {
        let reply = Reply::Raw(wire_fixture::sse(
            &wire_fixture::ASSESSED.replace("語尾まで聞き取れる。", wire_fixture::KEY),
        ));
        let mut f = fixture(reply, None);
        let target = save_local(&mut f, true);
        let local = local_records(&f);
        prepare(&mut f);
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        let runs = advice(&f, &target);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.state, AdviceRunState::Failed);
        assert_eq!(runs[0].run.send, SendCertainty::MayHaveBeenSent);
        assert!(runs[0].result.is_none() && runs[0].run.result.is_none());
        assert_eq!(
            runs[0].run.failure.as_ref().unwrap().code,
            serde_json::to_value(qwen_audio::ErrorCode::ResponseInvalid)
                .unwrap()
                .as_str()
                .unwrap()
        );
        assert!(!f.text.contains(wire_fixture::KEY));
        assert_eq!(local_records(&f), local);
        f.reopen_history();
        h::install_advice(&mut f.app, f.store.clone(), f.wire.clone());
        let current = HistoryWorker::for_store(f.app.storage.as_ref().unwrap())
            .unwrap()
            .load_saved(target.trial_id())
            .unwrap();
        assert_eq!(
            current.trial().match_evidence,
            target.trial().match_evidence
        );
        u::select_saved(&mut f.app, current);
        click(&mut f, "history-show");
        assert!(f.text.contains("送信された可能性"));
        assert!(!f.text.contains(wire_fixture::KEY));
        h::hide(&mut f.app);
        let backup = f.root.join("bu13-rejected-response-backup");
        f.app.export_backup_to(&backup).unwrap();
        assert_eq!(f.wire.count(), 1);
        assert_eq!(h::probe(&f.app).posts, Some(0));
        f.release_owner();
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(f.root.join("data/app.lock"))
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&lock).expect("real Storage lock must be released");
        fs2::FileExt::unlock(&lock).expect("fixture lock probe must release successfully");
        drop(lock);
        assert!(inventory(&f.root.join("data")).contains_key(Path::new("app.lock")));
        for root in [f.root.join("data"), backup] {
            for (_, bytes) in inventory(&root) {
                assert!(
                    !bytes
                        .windows(wire_fixture::KEY.len())
                        .any(|w| w == wire_fixture::KEY.as_bytes()),
                    "synthetic credential sentinel leaked into persistent artifact"
                );
            }
        }
        assert_eq!(f.wire.count(), 1);
    }
    // Local external-boundary wrapper inside saved_advice_ui; shared Wire unchanged.
    struct PreviewPostObserver {
        wire: std::sync::Arc<Wire>,
        observer: std::sync::Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    }
    impl PreviewPostObserver {
        fn observe_send(&self, observer: impl Fn() + Send + Sync + 'static) {
            assert!(self
                .observer
                .lock()
                .unwrap()
                .replace(std::sync::Arc::new(observer))
                .is_none());
        }
    }
    impl qwen_audio::Transport for PreviewPostObserver {
        fn send<'a>(
            &'a self,
            request: qwen_audio::ProviderRequest,
        ) -> qwen_audio::TransportFuture<'a> {
            let observer = self.observer.lock().unwrap().clone();
            if let Some(observer) = observer {
                observer();
            }
            qwen_audio::Transport::send(self.wire.as_ref(), request)
        }
    }
    fn bup_ordered_fixture() -> (Fixture, std::sync::Arc<PreviewPostObserver>) {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let observed = std::sync::Arc::new(PreviewPostObserver {
            wire: f.wire.clone(),
            observer: std::sync::Mutex::new(None),
        });
        // Registration precedes save/prepare; active consent is never replaced.
        h::install_advice(&mut f.app, f.store.clone(), observed.clone());
        (f, observed)
    }

    use crate::media::c0_speaker_tests::{
        self as shared_fixture, Case as SpeakerCase, Fault as SpeakerFault, Probe as SpeakerProbe,
    };
    use std::sync::atomic::Ordering as PlaybackOrdering;

    // Ensure a failed RED assertion does not strand a deliberately held handler.
    struct BupHeld(std::sync::Arc<SpeakerProbe>);
    impl Drop for BupHeld {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    fn bup_play(f: &mut Fixture, retain: bool) -> std::sync::Arc<SpeakerProbe> {
        let case = SpeakerCase {
            retain,
            ..Default::default()
        };
        let probe = case.probe.clone();
        let inspected = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = inspected.clone();
        let expected = wav();
        shared_fixture::observe_next_shared_wav(&mut f.app.speaker, case, move |actual, rate| {
            assert_eq!(
                actual,
                expected.as_slice(),
                "fixed WAV at real backend boundary"
            );
            assert_eq!(rate, 1.0);
            count.set(count.get() + 1);
        });
        click(f, PLAY);
        assert_eq!(
            inspected.get(),
            1,
            "actual UI Play did not reach synthetic backend"
        );
        assert_eq!(probe.creates.load(PlaybackOrdering::SeqCst), 1);
        assert_eq!(probe.calls().iter().filter(|&&c| c == "play").count(), 1);
        posts(f, 0);
        probe
    }

    #[test]
    fn bup01_actual_play_then_send_releases_same_player_before_transport_entry() {
        let (mut f, observer) = bup_ordered_fixture();
        let target = save_local(&mut f, false);
        let before = local_records(&f);
        prepare(&mut f);
        let probe = bup_play(&mut f, false);
        let checked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = checked.clone();
        let source = probe.clone();
        observer.observe_send(move || {
            for required in ["play", "pause", "rewind", "close", "drop"] {
                assert!(
                    source.calls().contains(&required),
                    "transport entry preceded same player's {required}"
                );
            }
            assert!(
                !source.failed_handler_retained(),
                "transport entry preceded handler release"
            );
            count.fetch_add(1, PlaybackOrdering::SeqCst);
        });
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        assert_eq!(checked.load(PlaybackOrdering::SeqCst), 1);
        f.wire.assert_request(0, wire_fixture::HOST, &wav());
        assert_eq!(advice(&f, &target).len(), 1);
        assert_eq!(local_records(&f), before);
        assert_eq!(probe.creates.load(PlaybackOrdering::SeqCst), 1);
    }

    #[test]
    fn bup02_retained_handler_blocks_send_until_release_and_new_explicit_action() {
        let (mut f, observer) = bup_ordered_fixture();
        let target = save_local(&mut f, false);
        let id = prepare(&mut f);
        let probe = bup_play(&mut f, true);
        let _release_on_unwind = BupHeld(probe.clone());
        let checked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = checked.clone();
        let source = probe.clone();
        observer.observe_send(move || {
            assert!(
                !source.failed_handler_retained(),
                "retained confirmation handler reached Transport"
            );
            assert!(source.calls().contains(&"close"));
            assert!(source.calls().contains(&"drop"));
            count.fetch_add(1, PlaybackOrdering::SeqCst);
        });
        click(&mut f, SEND);
        assert!(probe.calls().contains(&"close"));
        assert!(probe.calls().contains(&"drop"));
        posts(&f, 0);
        assert_eq!(checked.load(PlaybackOrdering::SeqCst), 0);
        assert!(
            advice(&f, &target).is_empty(),
            "Sending must not be saved while handler lives"
        );
        assert_eq!(
            h::preview(&f.app).unwrap().id,
            id,
            "blocked send consumed consent"
        );
        for _ in 0..3 {
            f.frame(vec![]);
            posts(&f, 0);
        }
        probe.release();
        for _ in 0..3 {
            f.frame(vec![]);
            posts(&f, 0);
        }
        assert!(advice(&f, &target).is_empty());
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        assert_eq!(checked.load(PlaybackOrdering::SeqCst), 1);
        assert_eq!(advice(&f, &target).len(), 1);
    }

    fn bup_assert_local_loss_and_retire_unrelated_qwen(f: &mut Fixture) {
        use super::super::backup_ui::{c0_evidence_tests as evidence, RestoreRuntimeDecision};
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            RestoreRuntimeDecision::Unknown
        ));
        assert!(
            h::probe(&f.app).first_loss.is_some(),
            "failed playback must retain history loss"
        );
        posts(f, 0);
        let scope = f.app.restore_runtime_evidence.clone();
        assert!(
            !evidence::probe(&scope).lost,
            "local playback failure poisoned unrelated Qwen scope"
        );
        let owner = f
            .app
            .qwen_dialog
            .as_ref()
            .unwrap()
            .controller
            .runtime_snapshot()
            .owner();
        u::close_reading(&mut f.app).unwrap();
        f.wait(|_| {
            evidence::probe(&scope)
                .owners
                .iter()
                .any(|p| p.owner == owner && p.lifecycle == "Quiesced")
        });
        let observed = evidence::probe(&scope);
        assert!(!observed.lost);
        let retired = observed.owners.iter().find(|p| p.owner == owner).unwrap();
        assert!(retired.adoption_revoked && retired.retirement.is_some());
        assert!(!retired.runtime_unknown);
        assert_eq!(retired.media_lost, [false; 3]);
        assert!(matches!(
            f.app.observe_restore_runtime().decision(),
            RestoreRuntimeDecision::Unknown
        ));
        assert!(h::probe(&f.app).first_loss.is_some());
        posts(f, 0);
    }

    #[test]
    fn bup03_stop_or_close_failure_prevents_sending_and_post() {
        for (fault, call) in [
            (SpeakerFault::Pause, "pause"),
            (SpeakerFault::Rewind, "rewind"),
            (SpeakerFault::Close, "close"),
        ] {
            let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
            let target = save_local(&mut f, false);
            let before = local_records(&f);
            prepare(&mut f);
            let probe = bup_play(&mut f, true);
            let _release_on_unwind = BupHeld(probe.clone());
            *probe.fault.lock().unwrap() = fault;
            click(&mut f, SEND);
            assert!(
                probe.calls().contains(&call),
                "requested fault must be reached"
            );
            posts(&f, 0);
            assert!(advice(&f, &target).is_empty());
            // Later local success cannot silently consume a previously blocked send.
            *probe.fault.lock().unwrap() = SpeakerFault::None;
            probe.release();
            for _ in 0..3 {
                f.frame(vec![]);
                posts(&f, 0);
            }
            assert!(advice(&f, &target).is_empty());
            assert_eq!(local_records(&f), before);
            assert!(
                f.app.speaker.restore_observation().lost,
                "stop/close failure must remain Unknown"
            );
            bup_assert_local_loss_and_retire_unrelated_qwen(&mut f);
        }
    }

    #[test]
    fn bup04_cancel_invalidates_consent_even_when_stop_fails() {
        for fault in [SpeakerFault::None, SpeakerFault::Pause, SpeakerFault::Close] {
            let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
            let target = save_local(&mut f, false);
            let before = local_records(&f);
            let id = prepare(&mut f);
            let probe = bup_play(&mut f, true);
            let _release_on_unwind = BupHeld(probe.clone());
            *probe.fault.lock().unwrap() = fault;
            click(&mut f, CANCEL);
            posts(&f, 0);
            assert!(h::preview(&f.app).is_none());
            assert!(
                f.app.send_saved_advice(id, &target).is_err(),
                "negative stale permission seam"
            );
            for _ in 0..3 {
                f.frame(vec![]);
                posts(&f, 0);
                assert!(h::preview(&f.app).is_none());
            }
            assert!(advice(&f, &target).is_empty());
            assert_eq!(local_records(&f), before);
            if fault != SpeakerFault::None {
                assert!(f.app.speaker.restore_observation().lost);
            }
            *probe.fault.lock().unwrap() = SpeakerFault::None;
            probe.release();
            if fault != SpeakerFault::None {
                bup_assert_local_loss_and_retire_unrelated_qwen(&mut f);
            }
        }
    }

    #[test]
    fn bup06_play_and_explicit_stop_alone_never_send() {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let target = save_local(&mut f, false);
        let id = prepare(&mut f);
        let probe = bup_play(&mut f, false);
        click(&mut f, "history-advice-stop");
        assert!(probe.calls().contains(&"close"));
        for _ in 0..3 {
            f.frame(vec![]);
            posts(&f, 0);
        }
        assert_eq!(h::preview(&f.app).unwrap().id, id);
        assert!(advice(&f, &target).is_empty());
    }

    fn bup_order_at_post(
        observer: &PreviewPostObserver,
        probe: std::sync::Arc<SpeakerProbe>,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        observer.observe_send(move || {
            let calls = probe.calls();
            for required in ["play", "pause", "rewind", "close", "drop"] {
                assert!(
                    calls.contains(&required),
                    "POST preceded same player's {required}"
                );
            }
            assert!(
                !probe.failed_handler_retained(),
                "POST preceded final retained handler release"
            );
            seen.fetch_add(1, PlaybackOrdering::SeqCst);
        });
        count
    }

    #[test]
    fn bup07_claim_entry_and_post_are_after_same_player_release() {
        let (mut f, observer) = bup_ordered_fixture();
        let target = save_local(&mut f, false);
        prepare(&mut f);
        let probe = bup_play(&mut f, false);
        let order = bup_order_at_post(&observer, probe.clone());
        let (entered, arrived) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        h::install(
            &mut f.app,
            Some(Gate {
                phase: Phase::AdviceBegin,
                entered,
                release: held,
            }),
            Fault::None,
        );
        click(&mut f, SEND);
        f.wait(|_| arrived.try_recv().is_ok());
        for required in ["pause", "rewind", "close", "drop"] {
            assert!(probe.calls().contains(&required));
        }
        assert!(!probe.failed_handler_retained());
        posts(&f, 0);
        release.send(()).unwrap();
        f.settle();
        posts(&f, 1);
        assert_eq!(order.load(PlaybackOrdering::SeqCst), 1);
        assert_eq!(advice(&f, &target).len(), 1);
    }

    #[test]
    fn bup08_retained_or_failed_stop_never_reaches_claim_worker_or_sending() {
        for fault in [
            SpeakerFault::None,
            SpeakerFault::Pause,
            SpeakerFault::Rewind,
            SpeakerFault::Close,
        ] {
            let (mut f, observer) = bup_ordered_fixture();
            let target = save_local(&mut f, false);
            let id = prepare(&mut f);
            let probe = bup_play(&mut f, true);
            let _release_on_unwind = BupHeld(probe.clone());
            *probe.fault.lock().unwrap() = fault;
            observer.observe_send(|| panic!("unreleased preview reached POST"));
            let (entered, arrived) = std::sync::mpsc::channel();
            let (_release, held) = std::sync::mpsc::channel();
            h::install(
                &mut f.app,
                Some(Gate {
                    phase: Phase::AdviceBegin,
                    entered,
                    release: held,
                }),
                Fault::None,
            );
            click(&mut f, SEND);
            for _ in 0..3 {
                f.frame(vec![]);
                posts(&f, 0);
            }
            assert!(
                arrived.try_recv().is_err(),
                "claim worker began while preview stop incomplete"
            );
            assert!(!h::probe(&f.app).worker);
            assert!(advice(&f, &target).is_empty());
            assert_eq!(
                h::preview(&f.app).unwrap().id,
                id,
                "blocked send must not consume consent"
            );
            click(&mut f, CANCEL);
            assert!(h::preview(&f.app).is_none());
            *probe.fault.lock().unwrap() = SpeakerFault::None;
            probe.release();
        }
    }

    #[test]
    fn bup09_escape_or_hide_retires_preview_without_recreating_consent_or_sending() {
        for exit in ["cancel", "escape", "hide"] {
            let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
            let target = save_local(&mut f, false);
            let id = prepare(&mut f);
            let probe = bup_play(&mut f, true);
            let _release_on_unwind = BupHeld(probe.clone());
            if exit == "hide" {
                u::close_reading(&mut f.app).unwrap();
            } else if exit == "cancel" {
                click(&mut f, CANCEL);
            } else {
                f.frame(vec![key_event(egui::Key::Escape, true, false)]);
                f.frame(vec![key_event(egui::Key::Escape, false, false)]);
            }
            assert!(h::preview(&f.app).is_none());
            posts(&f, 0);
            assert!(probe.calls().contains(&"close"));
            if exit == "hide" {
                assert!(
                    !f.app.notification_error.contains("原音を解放しています。"),
                    "ordinary handler retirement must not persist an error on hide"
                );
            }
            assert!(f.app.send_saved_advice(id, &target).is_err());
            for _ in 0..3 {
                f.frame(vec![]);
                posts(&f, 0);
                assert!(h::preview(&f.app).is_none());
            }
            assert!(advice(&f, &target).is_empty());
            probe.release();
            for _ in 0..3 {
                f.frame(vec![]);
                posts(&f, 0);
                assert!(h::preview(&f.app).is_none());
                assert!(
                    !matches!(
                        f.app.observe_restore_runtime().decision(),
                        super::super::backup_ui::RestoreRuntimeDecision::Unknown
                    ),
                    "normal handler retirement became Unknown after {exit}"
                );
                if exit == "hide" {
                    assert!(!f.app.notification_error.contains("原音を解放しています。"));
                }
            }
            assert!(!probe.failed_handler_retained());
            assert!(advice(&f, &target).is_empty());
            // A new explicit operation must work after the old handler retires.
            // history-show is a toggle: only hide needs to reopen the detail.
            if exit == "hide" {
                assert!(f.app.qwen_dialog.is_none());
                click(&mut f, "history-show");
            } else {
                assert!(f.app.qwen_dialog.is_some());
            }
            prepare_in_current_view(&mut f);
            if exit == "hide" {
                let state = browse::browse(&f.app);
                assert!(
                    state.starts > 0,
                    "reopened history did not start its reader"
                );
                assert!(browse_settled(&f));
            }
            let next_id = h::preview(&f.app).unwrap().id;
            assert_ne!(next_id, id);
            let next = bup_play(&mut f, false);
            assert_eq!(next.creates.load(PlaybackOrdering::SeqCst), 1);
            click(&mut f, CANCEL);
            posts(&f, 0);
            assert!(advice(&f, &target).is_empty());
        }
    }

    #[test]
    fn bup10_history_reservation_blocks_real_preview_button_before_backend_and_post() {
        let mut f = fixture(Reply::Feedback(wire_fixture::ASSESSED), None);
        let target = save_local(&mut f, false);
        prepare(&mut f);
        let case = SpeakerCase::default();
        let probe = case.probe.clone();
        shared_fixture::observe_next_shared_wav(&mut f.app.speaker, case, |_, _| {
            panic!("reserved preview reached backend")
        });
        f.app
            .restore_runtime_evidence
            .reserve_history_playback(72)
            .unwrap();
        // This existing action is expected to remain an explicit rejected request;
        // if U disables the button, assert disabled via actual Control instead.
        let c = visible(&mut f, PLAY);
        if c.enabled {
            click(&mut f, PLAY);
        } else {
            assert!(!c.enabled);
        }
        assert_eq!(probe.creates.load(PlaybackOrdering::SeqCst), 0);
        posts(&f, 0);
        assert!(advice(&f, &target).is_empty());
        assert!(f.app.restore_runtime_evidence.release_history_playback(72));
        click(&mut f, CANCEL);
    }

    #[test]
    fn bup11_compressed_original_and_playback_wav_stay_distinct_through_real_send() {
        let (mut f, observer) = bup_ordered_fixture();
        let original = include_bytes!("../../tools/qwen-audio/tests/fixtures/formats/tone.mp3");
        let path = f.root.join("synthetic-preview.mp3");
        fs::write(&path, original).unwrap();
        u::selected(&mut f.app, path.clone()).unwrap();
        f.wait(|f| !u::preview(&f.app).loading && u::quota(&f.app).is_some());
        let expected = u::preview(&f.app).playback;
        assert!(expected.starts_with(b"RIFF"));
        assert_ne!(expected.as_slice(), original);
        fs::write(path, b"changed source path").unwrap();
        click(&mut f, "history-save");
        f.settle();
        let target = saved(&f, 0);
        prepare(&mut f);
        let case = SpeakerCase::default();
        let probe = case.probe.clone();
        let inspected = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = inspected.clone();
        shared_fixture::observe_next_shared_wav(&mut f.app.speaker, case, move |wav, rate| {
            assert_eq!(wav, expected.as_slice());
            assert_eq!(rate, 1.0);
            seen.set(true);
        });
        click(&mut f, PLAY);
        assert!(inspected.get());
        posts(&f, 0);
        let order = bup_order_at_post(&observer, probe);
        click(&mut f, SEND);
        f.settle();
        posts(&f, 1);
        assert_eq!(order.load(PlaybackOrdering::SeqCst), 1);
        f.wire.assert_request(0, wire_fixture::HOST, original);
        assert_eq!(f.trials()[0].original, original);
        assert_eq!(advice(&f, &target).len(), 1);
    }
}

#[path = "audio_history_ui_tests.rs"]
mod audio_history_ui_tests;
mod history_compare_ui;
