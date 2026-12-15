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
    // Last: retain shared resource ownership through cleanup and unwinding.
    lease: HostFixtureLease,
}
impl Fixture {
    fn new(configured: bool, factory_fails: bool) -> Self {
        Self::with_reference(configured, factory_fails, None)
    }
    fn with_reference(configured: bool, factory_fails: bool, reference: Option<String>) -> Self {
        let lease = HostFixtureLease::acquire();
        let (ctx, mut app, root) = harness_tests::fixture();
        assert!(root.is_absolute() && root.starts_with(std::env::temp_dir()));
        assert_eq!(app.storage.as_ref().unwrap().dir, root.join("data"));
        let store = if configured {
            Store::configured()
        } else {
            Store::new(None)
        };
        let wire = Wire::new(Reply::Network);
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
            lease,
        };
        f.frame(vec![]);
        assert!(f.app.qwen_dialog.is_some(), "local preparation unavailable");
        f
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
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
            h::shutdown_and_join(&mut self.app);
            u::stop_and_join(&mut self.app);
            drop(self.app.0.take());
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
        fn reopen_history(&mut self) {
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
