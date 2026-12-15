//! Independent P1/P2 acceptance: reservation and shared playback retirement.
//! P1/P2 use real app reservation and shared synthetic Speaker only.
use super::*;
use crate::media::c0_speaker_tests::{self as speaker_fixture, Case, WAV};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

struct PFixture {
    ctx: egui::Context,
    app: Option<WordApp>,
    root: std::path::PathBuf,
    // Last: keep the common H/U save-resource lease through joins and cleanup.
    lease: Option<super::history_jobs_tests::HostFixtureLease>,
}
impl PFixture {
    fn new() -> Self {
        Self::with_lease(None)
    }
    fn new_history() -> Self {
        // Storage paths differ, but real commits share store::PROGRESS_WRITE.
        // Acquire once before fixture construction; child workers do not acquire it.
        Self::with_lease(Some(super::history_jobs_tests::HostFixtureLease::acquire()))
    }
    fn with_lease(lease: Option<super::history_jobs_tests::HostFixtureLease>) -> Self {
        let (ctx, app, root) = super::harness_tests::fixture();
        Self {
            ctx,
            app: Some(app),
            root,
            lease,
        }
    }
    fn app(&mut self) -> &mut WordApp {
        self.app.as_mut().unwrap()
    }
}
impl Drop for PFixture {
    fn drop(&mut self) {
        let already_panicking = std::thread::panicking();
        let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(app) = self.app.as_mut() {
                app.join_history_playback_fixture();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while app.restore_runtime_evidence.test_host_workers().0 != 0 {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "fixture host worker did not join"
                    );
                    app.restore_runtime_evidence.collect_finished();
                    p3_wait_turn(deadline);
                }
            }
            drop(self.app.take());
            // root is owned exclusively by the synthetic harness fixture.
            assert!(self.root.is_absolute() && self.root.starts_with(std::env::temp_dir()));
            std::fs::remove_dir_all(&self.root)
        }));
        match cleanup {
            Ok(Ok(())) => {
                if let Some(lease) = self.lease.as_mut() {
                    lease.mark_clean();
                }
            }
            Ok(Err(error)) if already_panicking => {
                eprintln!(
                    "PFixture cleanup failed after test failure: {error}; root={:?}",
                    self.root
                );
            }
            Err(_) if already_panicking => {
                eprintln!(
                    "PFixture cleanup panicked after test failure; root={:?}",
                    self.root
                );
            }
            Ok(Err(error)) => panic!("PFixture cleanup failed: {error}; root={:?}", self.root),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

#[test]
fn p12_01_reservation_gates_real_app_start_and_old_release_cannot_clear_it() {
    let mut f = PFixture::new();
    let app = f.app();
    assert!(app.check_speech_start().is_ok());
    let evidence = app.restore_runtime_evidence.clone();
    evidence.reserve_history_playback(10).unwrap();
    assert!(app.check_speech_start().is_err());
    assert!(evidence.reserve_history_playback(11).is_err());
    assert!(!evidence.release_history_playback(9));
    assert_eq!(evidence.history_playback_generation(), Some(10));
    assert!(evidence.release_history_playback(10));
    assert!(app.check_speech_start().is_ok());
    evidence.reserve_history_playback(11).unwrap();
    assert!(!evidence.release_history_playback(10));
    assert_eq!(evidence.history_playback_generation(), Some(11));
    assert!(evidence.release_history_playback(11));
}

#[test]
fn p12_02_shared_backend_not_created_while_reserved_but_new_play_succeeds() {
    let mut f = PFixture::new();
    let app = f.app();
    let case = Case::default();
    let probe = case.probe.clone();
    let seen = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = seen.clone();
    speaker_fixture::observe_next_shared_wav(&mut app.speaker, case, move |wav, rate| {
        assert_eq!(wav, WAV);
        assert_eq!(rate, 1.0);
        count.set(count.get() + 1);
    });
    let evidence = app.restore_runtime_evidence.clone();
    evidence.reserve_history_playback(1).unwrap();
    assert!(app.speaker.play_wav(WAV, 1.0).is_err());
    assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
    assert_eq!(seen.get(), 0);
    assert!(evidence.release_history_playback(1));
    app.speaker.play_wav(WAV, 1.0).unwrap();
    assert_eq!(probe.creates.load(Ordering::SeqCst), 1);
    assert_eq!(seen.get(), 1);
    assert_eq!(probe.calls().iter().filter(|&&c| c == "play").count(), 1);
    assert!(app.stop_speech());
}

#[test]
fn p12_03_resume_never_restarts_existing_player_during_reservation() {
    let mut f = PFixture::new();
    let app = f.app();
    let case = Case::default();
    let probe = case.probe.clone();
    speaker_fixture::play_shared(&mut app.speaker, WAV, 1.0, case).unwrap();
    app.speaker.pause().unwrap();
    let before = probe.calls().iter().filter(|&&c| c == "play").count();
    app.restore_runtime_evidence
        .reserve_history_playback(1)
        .unwrap();
    assert!(app.speaker.resume().is_err());
    assert_eq!(
        probe.calls().iter().filter(|&&c| c == "play").count(),
        before
    );
    assert!(
        app.stop_speech(),
        "reservation must permit stop and retirement"
    );
    assert!(app.restore_runtime_evidence.release_history_playback(1));
}

#[test]
fn p12_04_completed_pending_synthesis_is_retired_without_player_or_delayed_replay() {
    for complete in [false, true] {
        let mut f = PFixture::new();
        let app = f.app();
        let probe = speaker_fixture::begin_shared_tts(&mut app.speaker);
        app.restore_runtime_evidence
            .reserve_history_playback(1)
            .unwrap();
        assert!(
            app.speaker.resume().is_err(),
            "pending play_when_ready must not bypass reservation"
        );
        if complete {
            probe.complete();
        } else {
            probe.terminal();
        }
        let _ = app.speaker.snapshot();
        app.speaker.collect_retired();
        assert_eq!(probe.calls()[2], 0, "pending completion created a player");
        assert_eq!(probe.calls()[3], 1, "synthetic operation was not retired");
        assert!(app.restore_runtime_evidence.release_history_playback(1));
        for _ in 0..3 {
            let _ = app.speaker.snapshot();
            app.speaker.collect_retired();
        }
        assert_eq!(
            probe.calls()[2],
            0,
            "reservation release replayed a stale synthesis"
        );
    }
}

#[test]
fn p12_05_asset_play_path_obeys_reservation_before_creating_shared_backend() {
    let mut f = PFixture::new();
    let app = f.app();
    // Match chat_media::asset_store: AssetStore itself adds its assets directory.
    let asset = wordweave5::assets::AssetStore::new(app.storage.as_ref().unwrap().dir.clone())
        .put(wordweave5::assets::AssetKind::AudioWav, WAV)
        .unwrap();
    let case = Case::default();
    let probe = case.probe.clone();
    speaker_fixture::observe_next_shared_wav(&mut app.speaker, case, |wav, _rate| {
        assert_eq!(wav, WAV)
    });
    app.restore_runtime_evidence
        .reserve_history_playback(1)
        .unwrap();
    app.play_asset(&asset);
    assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
    assert!(app.restore_runtime_evidence.release_history_playback(1));
    app.play_asset(&asset);
    assert_eq!(
        probe.creates.load(Ordering::SeqCst),
        1,
        "positive control catches broken asset fixture"
    );
    assert!(app.stop_speech());
}

#[test]
fn p12_06_playsound_route_rejects_spawn_while_reserved() {
    let mut f = PFixture::new();
    let app = f.app();
    app.wav = Some(WAV.to_vec());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let evidence = app.restore_runtime_evidence.clone();
    let before = evidence.test_host_spawn_attempts();
    evidence.reserve_history_playback(1).unwrap();
    app.launch_recorded_playback_with(move |_, _| {
        seen.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert_eq!(evidence.test_host_spawn_attempts(), before);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(app.pending.is_none());
    assert!(evidence.release_history_playback(1));
}

#[test]
fn p12_07_playsound_result_received_does_not_mean_worker_joined() {
    let mut f = PFixture::new();
    let ctx = f.ctx.clone();
    let app = f.app();
    app.wav = Some(WAV.to_vec());
    let evidence = app.restore_runtime_evidence.clone();
    let (release, held) = std::sync::mpsc::channel();
    evidence.test_hold_host_worker(held);
    let (reached, arrived) = std::sync::mpsc::channel();
    app.launch_recorded_playback_with(move |bytes, _| {
        assert_eq!(bytes, WAV);
        reached.send(()).unwrap();
        Ok(())
    });
    arrived
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("synthetic playback closure reached");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.pending.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "result was not collected"
        );
        app.tick(&ctx);
        p3_wait_turn(deadline);
    }
    assert_eq!(evidence.test_host_workers(), (1, false));
    // P3 must request a real saved DetailKey HERE and prove history create/play
    // stays zero. This case independently establishes result-vs-join fixture.
    release.send(()).unwrap();
    while evidence.test_host_workers().0 != 0 {
        assert!(std::time::Instant::now() < deadline);
        evidence.collect_finished();
        p3_wait_turn(deadline);
    }
    assert_eq!(evidence.test_host_workers(), (0, false));
}

#[test]
fn p12_08_normal_speech_and_settings_preview_respect_reservation_before_synthesis() {
    for preview in [false, true] {
        let mut f = PFixture::new();
        let app = f.app();
        let settings = app.progress.settings.clone();
        let probe = speaker_fixture::observe_next_shared_tts(&mut app.speaker);
        let evidence = app.restore_runtime_evidence.clone();
        evidence.reserve_history_playback(1).unwrap();
        if preview {
            app.say_with_settings("synthetic reservation check", &settings, true);
        } else {
            app.say("synthetic reservation check");
        }
        assert!(!app.speaker.restore_observation().active);
        assert_eq!(probe.calls(), [0, 0, 0, 0]);
        assert!(evidence.release_history_playback(1));
        if preview {
            app.say_with_settings("synthetic reservation check", &settings, true);
        } else {
            app.say("synthetic reservation check");
        }
        assert!(app.speaker.restore_observation().active);
        probe.complete();
        app.speaker.snapshot().unwrap();
        assert_eq!(
            probe.calls()[2],
            1,
            "positive control must use synthetic synthesis"
        );
        assert!(app.stop_speech());
    }
}

// Canonical P3-only append to current src/app/history_playback_tests.rs. Never copy old P1/P2 drafts.
// No real device. S's cfg(test) worker/backend seams are required.
use super::history_playback::{observe_next_history_wav, HistoryPlaybackTestHooks};
use wordweave5::audio_history::CommittedHistoryHead;
use wordweave5::audio_history::{
    self as hist,
    jobs::{DetailKey, DraftMetadata, HistoryWorker, PersistOutcome, SaveDraft},
};

fn p3_hash(bytes: &[u8]) -> hist::Sha256 {
    hist::Sha256::parse(&wordweave5::assets::sha256(bytes).unwrap()).unwrap()
}
fn p3_saved_key(app: &mut WordApp) -> DetailKey {
    p3_saved_audio(app, qwen_audio::AudioInput::parse(WAV.to_vec()).unwrap())
}
fn p3_saved_audio(app: &mut WordApp, audio: qwen_audio::AudioInput) -> DetailKey {
    let key = p3_persist_audio(app, audio);
    p3_adopt_committed_root(app, &key);
    key
}
fn p3_adopt_committed_root(app: &mut WordApp, key: &DetailKey) {
    // Normal app save completion adopts the committed root before displaying
    // playback results. Read the actual Storage instead of inventing a head.
    let committed = app.storage.as_ref().unwrap().read_progress().unwrap();
    assert_eq!(committed.audio_history.as_ref(), Some(&key.root));
    app.progress.audio_history = committed.audio_history;
}
fn p3_persist_audio(app: &WordApp, audio: qwen_audio::AudioInput) -> DetailKey {
    // Independent-writer scenarios intentionally do not adopt this root into
    // app.progress: decision-time disk validation must catch the difference.
    let draft = SaveDraft::new(
        audio,
        DraftMetadata {
            source: hist::SourceTag {
                host: "wordweave5".into(),
                id: "synthetic-p3".into(),
                version: "1".into(),
            },
            reference: "Fixed P3 text.\n固定全文".into(),
            origin: hist::Origin::Imported,
            warnings: vec![],
            capture: hist::CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: p3_hash(
                    br#"{"device":null,"distance":null,"gain":null,"environment":null}"#,
                ),
            },
            claim: hist::PracticeClaim::Reference,
        },
    )
    .unwrap();
    let mut worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
    let attempt = worker.freeze(draft).unwrap();
    let saved = match worker
        .persist(&attempt, &std::sync::atomic::AtomicBool::new(false))
        .outcome
    {
        PersistOutcome::Committed(s) => s,
        PersistOutcome::NeedsDuplicateConfirmation(prompt) => panic!(
            "saved fixture unexpectedly required duplicate approval: {:?}",
            prompt.matches()
        ),
        PersistOutcome::Failed(error) => panic!("saved fixture failed: {error:?}"),
        PersistOutcome::Unconfirmed(error) => panic!("saved fixture was unconfirmed: {error:?}"),
        PersistOutcome::CancelledBeforeCommit => panic!("saved fixture unexpectedly cancelled"),
        PersistOutcome::AlreadyTerminal(_) => {
            panic!("saved fixture unexpectedly recovered a terminal run")
        }
    };
    DetailKey {
        root: saved.root().clone(),
        target: saved.target().clone(),
        analysis: None,
        advice: None,
        reflection: None,
    }
}
fn p3_wait_turn(deadline: std::time::Instant) {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    std::thread::park_timeout(remaining.min(std::time::Duration::from_millis(1)));
}
#[track_caller]
fn p3_poll_until(app: &mut WordApp, ready: impl FnMut(&WordApp) -> bool) {
    p3_poll_until_diagnostic(app, ready, |_| String::new());
}
#[track_caller]
fn p3_poll_until_diagnostic(
    app: &mut WordApp,
    mut ready: impl FnMut(&WordApp) -> bool,
    diagnostic: impl Fn(&WordApp) -> String,
) {
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(5);
    loop {
        app.poll_history_playback();
        if ready(app) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "bounded fixture barrier not reached: elapsed={:?}, now={:?}, reservation={:?}, playback_busy={}, playback_loss={:?}, close_pending={}, {}",
            started.elapsed(), std::time::SystemTime::now(),
            app.restore_runtime_evidence.history_playback_generation(),
            app.history_playback.busy(), app.history_playback.loss,
            app.history_playback.close_pending(), diagnostic(app)
        );
        p3_wait_turn(deadline);
    }
}
fn p3_backend(app: &mut WordApp, retain: bool) -> Arc<speaker_fixture::Probe> {
    let case = Case {
        retain,
        ..Default::default()
    };
    let probe = case.probe.clone();
    observe_next_history_wav(app, case, |bytes, rate| {
        assert_eq!(bytes, WAV);
        assert_eq!(rate, 1.0);
    });
    probe
}

#[test]
fn p3_01_registered_spawn_failure_and_untransferred_cancel_never_create_player() {
    for spawn_failure in [false, true] {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let probe = p3_backend(app, false);
        let hooks = if spawn_failure {
            HistoryPlaybackTestHooks {
                fail_spawn: true,
                ..Default::default()
            }
        } else {
            HistoryPlaybackTestHooks {
                after_registration: Some(Box::new(|app| app.cancel_history_playback())),
                ..Default::default()
            }
        };
        app.observe_next_history_playback(hooks);
        let _ = app.request_history_playback(&key);
        p3_poll_until(app, |a| {
            a.restore_runtime_evidence
                .history_playback_generation()
                .is_none()
        });
        assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
        assert!(app.history_heard_original_for(&key).is_none());
    }
}

#[test]
fn p3_02_cancel_at_real_before_play_barrier_prevents_play_and_heard_token() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        before_play: Some(Box::new(move || {
            ready_tx.send(()).unwrap();
            held.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        })),
        ..Default::default()
    });
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| ready.try_recv().is_ok());
    app.cancel_history_playback();
    assert!(app.history_heard_original_for(&key).is_none());
    release.send(()).unwrap();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert!(!probe.calls().contains(&"play"));
    assert!(app.history_heard_original_for(&key).is_none());
}

#[test]
fn p3_03_normal_short_ended_waits_for_both_handlers_then_yields_fixed_target() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, true);
    let _held = P3Held(probe.clone());
    probe.set_snapshot_position(0.0);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| probe.calls().contains(&"play"));
    assert!(probe.emit_ended(), "actual Ended handler must exist");
    p3_poll_until(app, |_| probe.calls().contains(&"drop"));
    assert!(matches!(
        app.observe_restore_runtime().decision(),
        super::backup_ui::RestoreRuntimeDecision::Blocked
    ));
    assert!(app.history_heard_original_for(&key).is_none());
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_some());
    probe.release_ended();
    app.poll_history_playback();
    assert!(app.history_heard_original_for(&key).is_none());
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_some());
    probe.release_failed();
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    let heard = app.history_heard_original_for(&key).unwrap();
    assert_eq!(heard.root, key.root);
    assert_eq!(heard.target, key.target);
    assert_eq!(heard.original.sha256, p3_hash(WAV));
    assert_eq!(
        heard.reference,
        p3_hash("Fixed P3 text.\n固定全文".as_bytes())
    );
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_none());
    assert!(matches!(
        app.observe_restore_runtime().decision(),
        super::backup_ui::RestoreRuntimeDecision::Ready
    ));

    // Painting may use the last adopted root, but accepting heard evidence
    // must recheck the committed head even before the UI adopts a new root.
    assert!(app.history_heard_original_for_display(&key).is_some());
    let mut other_wav = WAV.to_vec();
    other_wav[44..46].copy_from_slice(&1i16.to_le_bytes());
    let newer = p3_persist_audio(app, qwen_audio::AudioInput::parse(other_wav).unwrap());
    assert_ne!(newer.root, key.root);
    assert_eq!(app.progress.audio_history.as_ref(), Some(&key.root));
    assert_eq!(
        wordweave5::store::ProgressHistoryHead
            .read_current(app.storage.as_ref().unwrap())
            .unwrap(),
        Some(newer.root.clone())
    );
    assert!(app.history_heard_original_for_display(&key).is_some());
    assert!(app.history_heard_original_for(&key).is_none());
    p3_adopt_committed_root(app, &newer);
    assert!(app.history_heard_original_for_display(&key).is_none());
    assert!(app.history_heard_original_for(&key).is_none());
    assert!(app.history_heard_original_for_display(&newer).is_none());
}

#[test]
fn p3_04_failure_before_ended_after_snapshot_or_after_stop_never_yields_heard() {
    for phase in 0..3 {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let probe = p3_backend(app, true);
        let _held = P3Held(probe.clone());
        probe.set_snapshot_position(0.0);
        let phase_started = std::time::Instant::now();
        let state = |app: &WordApp, point: &str| {
            let owner = super::history_jobs::test_support::probe(app);
            format!("p3_04 phase={phase} point={point} phase_elapsed={:?} owner={} owner_generation={} owner_worker={} owner_loss={:?} created={} failed_handler_retained={} calls={:?} issue={:?} heard={}",
                phase_started.elapsed(), owner.owner, owner.generation, owner.worker, owner.first_loss,
                probe.creates.load(Ordering::SeqCst), probe.failed_handler_retained(), probe.calls(),
                app.history_playback_issue_for(&key), app.history_heard_original_for(&key).is_some())
        };
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (final_tx, final_rx) = std::sync::mpsc::channel();
        let (final_release, final_held) = std::sync::mpsc::channel();
        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        let (drop_release, drop_held) = std::sync::mpsc::channel();
        let hook_probe = probe.clone();
        let drop_probe = probe.clone();
        let mut hooks = HistoryPlaybackTestHooks {
            after_first_playback_snapshot: Some(Box::new(move || {
                started_tx.send(std::time::Instant::now()).unwrap();
            })),
            // Hold after Drop returns but before the worker returns, so final
            // handler release and the real worker join remain distinct events.
            after_release_before_return: Some(Box::new(move || {
                dropped_tx.send(std::time::Instant::now()).unwrap();
                match drop_held.recv_timeout(std::time::Duration::from_secs(5)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {},
                    Err(error) => panic!("p3_04 phase={phase} worker after_release wait: {error:?}; now={:?}; calls={:?}", std::time::SystemTime::now(), drop_probe.calls()),
                }
            })),
            ..Default::default()
        };
        if phase != 2 {
            hooks.after_final_snapshot = Some(Box::new(move || {
                final_tx.send(std::time::Instant::now()).unwrap();
                match final_held.recv_timeout(std::time::Duration::from_secs(5)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {},
                    Err(error) => panic!("p3_04 phase={phase} worker final_snapshot wait: {error:?}; now={:?}; calls={:?}", std::time::SystemTime::now(), hook_probe.calls()),
                }
            }));
        }
        app.observe_next_history_playback(hooks);
        app.request_history_playback(&key).unwrap();
        p3_poll_until_diagnostic(
            app,
            |_| match started_rx.try_recv() {
                Ok(_) => true,
                Err(std::sync::mpsc::TryRecvError::Empty) => false,
                Err(error) => panic!(
                    "p3_04 phase={phase} first_snapshot sender disconnected: {error:?}; calls={:?}",
                    probe.calls()
                ),
            },
            |a| state(a, "first actual playback snapshot"),
        );
        assert!(
            probe.calls().contains(&"play"),
            "{}",
            state(app, "before first event")
        );
        if phase == 0 {
            assert!(probe.emit_failed(), "{}", state(app, "first Failed"));
        } else {
            assert!(probe.emit_ended(), "{}", state(app, "first Ended"));
        }
        if phase != 2 {
            p3_poll_until_diagnostic(
                app,
                |_| {
                    match final_rx.try_recv() {
                Ok(_) => true,
                Err(std::sync::mpsc::TryRecvError::Empty) => false,
                Err(error) => panic!("p3_04 phase={phase} final_snapshot sender disconnected: {error:?}; calls={:?}", probe.calls()),
            }
                },
                |a| state(a, "after final snapshot before stop"),
            );
            if phase == 0 {
                assert!(probe.emit_ended(), "{}", state(app, "Ended after Failed"));
            } else {
                assert!(
                    probe.emit_failed(),
                    "{}",
                    state(app, "Failed after final snapshot")
                );
            }
            assert!(app.history_heard_original_for(&key).is_none());
            final_release.send(()).unwrap();
        }
        p3_poll_until_diagnostic(
            app,
            |_| match dropped_rx.try_recv() {
                Ok(_) => true,
                Err(std::sync::mpsc::TryRecvError::Empty) => false,
                Err(error) => panic!(
                    "p3_04 phase={phase} after_release sender disconnected: {error:?}; calls={:?}",
                    probe.calls()
                ),
            },
            |a| state(a, "Drop complete and worker return held"),
        );
        if phase == 2 {
            assert!(
                probe.emit_failed(),
                "{}",
                state(app, "Failed after stop and Drop")
            );
        }
        for expected in ["pause", "rewind", "close", "drop"] {
            assert!(
                probe.calls().contains(&expected),
                "missing {expected}; {}",
                state(app, "before releasing handlers")
            );
        }
        assert!(
            probe.failed_handler_retained(),
            "{}",
            state(app, "retained handler transfer complete")
        );
        assert!(app.history_heard_original_for(&key).is_none());
        probe.release_ended();
        probe.release_failed();
        drop_release.send(()).unwrap();
        p3_poll_until_diagnostic(
            app,
            |a| {
                a.restore_runtime_evidence
                    .history_playback_generation()
                    .is_none()
            },
            |a| state(a, "joined and reservation released"),
        );
        assert!(
            app.history_heard_original_for(&key).is_none(),
            "{}",
            state(app, "final Heard rejection")
        );
        assert!(
            app.history_playback_issue_for(&key).is_some(),
            "{}",
            state(app, "final target failure display")
        );
    }
}
#[test]
fn p3_05_either_handler_install_failure_never_yields_heard_target() {
    for fault in [
        speaker_fixture::Fault::Install,
        speaker_fixture::Fault::InstallEnded,
    ] {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let probe = p3_backend(app, true);
        let _held = P3Held(probe.clone());
        *probe.fault.lock().unwrap() = fault;
        app.request_history_playback(&key).unwrap();
        p3_poll_until(app, |_| probe.calls().contains(&"drop"));
        assert!(
            probe.creates.load(Ordering::SeqCst) > 0,
            "fixture did not reach synthetic player"
        );
        probe.release_ended();
        probe.release_failed();
        for _ in 0..4 {
            app.poll_history_playback();
            assert!(app.history_heard_original_for(&key).is_none());
        }
    }
}

#[test]
fn p3_06_playsound_not_joined_blocks_history_backend_even_after_result_received() {
    let mut f = PFixture::new_history();
    let ctx = f.ctx.clone();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    app.wav = Some(WAV.to_vec());
    let evidence = app.restore_runtime_evidence.clone();
    let (release, held) = std::sync::mpsc::channel();
    evidence.test_hold_host_worker(held);
    app.launch_recorded_playback_with(|bytes, _| {
        assert_eq!(bytes, WAV);
        Ok(())
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.pending.is_some() {
        assert!(std::time::Instant::now() < deadline);
        app.tick(&ctx);
        p3_wait_turn(deadline);
    }
    assert_eq!(evidence.test_host_workers(), (1, false));
    let _ = app.request_history_playback(&key);
    for _ in 0..3 {
        app.poll_history_playback();
    }
    assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    while evidence.test_host_workers().0 != 0 {
        assert!(std::time::Instant::now() < deadline);
        evidence.collect_finished();
        p3_wait_turn(deadline);
    }
    // Explicitly discard any still-pending request; no implicit replay after join.
    app.cancel_history_playback();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
}

// Append to app::history_playback_tests; reuse PFixture/p3_saved_key/p3_hash.
#[test]
fn p3_07_saved_input_corruption_never_reaches_player_or_changes_fixed_metadata() {
    for missing in [false, true] {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let root = app.storage.as_ref().unwrap().dir.clone();
        let worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
        let before = worker.load_saved(&key.target.id).unwrap().trial().clone();
        let path = root
            .join("audio-history/assets")
            .join(format!("{}.bin", p3_hash(WAV).as_str()));
        if missing {
            std::fs::remove_file(&path).unwrap();
        } else {
            std::fs::write(&path, b"corrupt synthetic original").unwrap();
        }
        let probe = p3_backend(app, false);
        let _ = app.request_history_playback(&key);
        p3_poll_until(app, |a| {
            a.restore_runtime_evidence
                .history_playback_generation()
                .is_none()
        });
        assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
        assert!(app.history_heard_original_for(&key).is_none());
        let detail = worker.history_detail(&key).unwrap();
        assert!(detail.original.is_err());
        assert_eq!(detail.trial, before);
        assert_eq!(
            wordweave5::store::ProgressHistoryHead
                .read_current(app.storage.as_ref().unwrap())
                .unwrap(),
            Some(key.root)
        );
    }
}

#[test]
fn p3_08_playback_input_accounts_for_external_retention_before_allocating_more_audio() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
    let control = hist::jobs::JobControl::new(1, 0);
    let normal = worker.playback_input(&key, &control);
    assert!(normal.stopped && !normal.cleanup_warning);
    let audio = normal.audio.expect("positive control: valid tiny WAV");
    assert_eq!(audio.bytes(), WAV);
    assert_eq!(audio.playback_wav(), WAV);
    drop(audio);
    for retained in [64 * 1024 * 1024, usize::MAX] {
        let report = worker.playback_input(&key, &hist::jobs::JobControl::new(2, retained));
        assert!(
            report.audio.is_err(),
            "retained buffers exhausted budget before playback allocation"
        );
        assert!(report.stopped);
    }
    assert_eq!(
        worker.load_saved(&key.target.id).unwrap().audio_hash(),
        &p3_hash(WAV)
    );
}

#[test]
fn p3_09_cancelled_saved_playback_input_never_returns_decoded_audio() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
    let control = hist::jobs::JobControl::new(3, 0);
    control.cancel();
    let report = worker.playback_input(&key, &control);
    assert!(report.audio.is_err());
    assert!(report.stopped);
    assert_eq!(
        worker.load_saved(&key.target.id).unwrap().audio_hash(),
        &p3_hash(WAV)
    );
}

// Append to history_playback_tests; existing P3 backend/owner hooks only.
#[test]
fn p3_10_retired_notification_source_cannot_affect_a_new_generation() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let old = p3_backend(app, false);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| old.calls().contains(&"play"));
    assert!(old.emit_ended());
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    let new = p3_backend(app, false);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| new.calls().contains(&"play"));
    let generation = app.restore_runtime_evidence.history_playback_generation();
    assert!(generation.is_some());
    assert!(
        !old.emit_failed(),
        "retired weak source must not retain an old callback"
    );
    assert!(!old.emit_ended());
    app.poll_history_playback();
    assert_eq!(
        app.restore_runtime_evidence.history_playback_generation(),
        generation
    );
    assert!(app.history_heard_original_for(&key).is_none());
    assert!(new.emit_ended());
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
}

#[test]
fn p3_11_cancel_stops_playback_but_keeps_reservation_until_last_handler_release() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
    let saved = worker.load_saved(&key.target.id).unwrap().trial().clone();
    let probe = p3_backend(app, true);
    let _held = P3Held(probe.clone());
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| probe.calls().contains(&"play"));
    app.cancel_history_playback(); // U must separately prove its hide action invokes this path.
    p3_poll_until(app, |_| probe.calls().contains(&"drop"));
    assert!(probe.calls().contains(&"close"));
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_some());
    assert!(app.history_heard_original_for(&key).is_none());
    probe.release_failed();
    app.poll_history_playback();
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_some());
    probe.release_ended();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert!(app.history_heard_original_for(&key).is_none());
    assert_eq!(worker.load_saved(&key.target.id).unwrap().trial(), &saved);
}

#[test]
fn p3_12_stop_or_close_failure_never_grants_heard_target_after_later_handler_release() {
    for fault in [
        speaker_fixture::Fault::Pause,
        speaker_fixture::Fault::Rewind,
        speaker_fixture::Fault::Close,
    ] {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let probe = p3_backend(app, true);
        let _held = P3Held(probe.clone());
        app.request_history_playback(&key).unwrap();
        p3_poll_until(app, |_| probe.calls().contains(&"play"));
        *probe.fault.lock().unwrap() = fault;
        app.cancel_history_playback();
        p3_poll_until(app, |_| probe.calls().contains(&"drop"));
        probe.release_failed();
        probe.release_ended();
        app.join_history_playback_fixture();
        for _ in 0..4 {
            app.poll_history_playback();
            assert!(app.history_heard_original_for(&key).is_none());
            assert!(app
                .restore_runtime_evidence
                .history_playback_generation()
                .is_some());
            assert!(matches!(
                app.observe_restore_runtime().decision(),
                super::backup_ui::RestoreRuntimeDecision::Unknown
            ));
        }
        assert_eq!(
            HistoryWorker::for_store(app.storage.as_ref().unwrap())
                .unwrap()
                .load_saved(&key.target.id)
                .unwrap()
                .audio_hash(),
            &p3_hash(WAV)
        );
        // Failure stays Unknown. Do not assert normal Ready/reservation release.
    }
}

// Does not replace worker join. Shutdown must run after this guard releases callbacks.
struct P3Held(Arc<speaker_fixture::Probe>);
impl Drop for P3Held {
    fn drop(&mut self) {
        self.0.release_ended();
        self.0.release_failed();
    }
}

#[test]
fn p3_13_new_request_waits_for_old_identity_handlers_and_cancel_clears_queue() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let old = p3_backend(app, true);
    let _held = P3Held(old.clone());
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| old.calls().contains(&"play"));
    let generation = app.restore_runtime_evidence.history_playback_generation();
    let next = p3_backend(app, false);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| old.calls().contains(&"drop"));
    assert_eq!(next.creates.load(Ordering::SeqCst), 0);
    assert_eq!(
        app.restore_runtime_evidence.history_playback_generation(),
        generation
    );
    assert!(app.history_heard_original_for(&key).is_none());
    old.release_failed();
    app.poll_history_playback();
    assert_eq!(next.creates.load(Ordering::SeqCst), 0);
    app.cancel_history_playback();
    old.release_ended();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert_eq!(next.creates.load(Ordering::SeqCst), 0);
    assert!(app.history_heard_original_for(&key).is_none());
}

#[test]
fn p3_14_normal_ended_waits_when_failed_handler_is_released_first() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, true);
    let _held = P3Held(probe.clone());
    probe.set_snapshot_position(0.0);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| probe.calls().contains(&"play"));
    assert!(probe.emit_ended());
    p3_poll_until(app, |_| probe.calls().contains(&"drop"));
    probe.release_failed();
    app.poll_history_playback();
    assert!(app.history_heard_original_for(&key).is_none());
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_some());
    probe.release_ended();
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_none());
}

#[test]
fn p3_15_root_advance_while_start_is_held_never_plays_the_old_request() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        before_play: Some(Box::new(move || {
            ready_tx.send(()).unwrap();
            match held.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("root-advance fixture did not release its start barrier")
                }
            }
        })),
        ..Default::default()
    });
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| ready.try_recv().is_ok());
    // A real independent writer advances the committed root while the old worker waits.
    let mut other_wav = WAV.to_vec();
    other_wav[44..46].copy_from_slice(&1i16.to_le_bytes());
    assert_ne!(p3_hash(&other_wav), p3_hash(WAV));
    let newer = p3_persist_audio(app, qwen_audio::AudioInput::parse(other_wav).unwrap());
    assert_ne!(newer.root, key.root);
    assert_eq!(
        app.progress.audio_history.as_ref(),
        Some(&key.root),
        "independent writer must leave the displayed root stale"
    );
    release.send(()).unwrap();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert!(!probe.calls().contains(&"play"));
    assert!(app.history_heard_original_for(&key).is_none());
    assert_eq!(
        wordweave5::store::ProgressHistoryHead
            .read_current(app.storage.as_ref().unwrap())
            .unwrap(),
        Some(newer.root)
    );
}

#[test]
fn p3_16_released_player_and_both_handlers_still_need_actual_worker_join() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    probe.set_snapshot_position(0.0);
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        after_release_before_return: Some(Box::new(move || {
            ready_tx.send(()).unwrap();
            held.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        })),
        ..Default::default()
    });
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| probe.calls().contains(&"play"));
    assert!(probe.emit_ended());
    p3_poll_until(app, |_| ready.try_recv().is_ok());
    for required in ["pause", "rewind", "close", "drop"] {
        assert!(probe.calls().contains(&required));
    }
    assert!(!probe.emit_failed());
    assert!(!probe.emit_ended());
    for _ in 0..3 {
        app.poll_history_playback();
        assert!(app.history_heard_original_for(&key).is_none());
        assert!(app
            .restore_runtime_evidence
            .history_playback_generation()
            .is_some());
    }
    release.send(()).unwrap();
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    assert!(app
        .restore_runtime_evidence
        .history_playback_generation()
        .is_none());
}

#[test]
fn p3_17_old_detached_notifications_cannot_fail_or_finish_new_generation() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let old = p3_backend(app, false);
    old.set_snapshot_position(0.0);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| old.calls().contains(&"play"));
    let old_notify = old
        .detached_history_notification()
        .expect("registered real event target");
    assert!(old.emit_ended());
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    let new = p3_backend(app, false);
    new.set_snapshot_position(0.0);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| new.calls().contains(&"play"));
    let generation = app.restore_runtime_evidence.history_playback_generation();
    for failed in [false, true, false] {
        old_notify(failed);
        app.poll_history_playback();
        assert_eq!(
            app.restore_runtime_evidence.history_playback_generation(),
            generation
        );
        assert!(app.history_heard_original_for(&key).is_none());
        assert!(!new.calls().contains(&"close"));
    }
    assert!(new.emit_ended());
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
}

#[test]
fn p3_18_display_invalidation_before_play_rejects_same_root_and_target() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        before_play: Some(Box::new(move || {
            ready_tx.send(()).unwrap();
            held.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        })),
        ..Default::default()
    });
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| ready.try_recv().is_ok());
    app.invalidate_history_playback_display();
    release.send(()).unwrap();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert!(!probe.calls().contains(&"play"));
    assert!(app.history_heard_original_for(&key).is_none());
    assert_eq!(
        wordweave5::store::ProgressHistoryHead
            .read_current(app.storage.as_ref().unwrap())
            .unwrap(),
        Some(key.root.clone())
    );
    let next = p3_backend(app, false);
    next.set_snapshot_position(0.0);
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| next.calls().contains(&"play"));
    assert!(next.emit_ended());
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    app.invalidate_history_playback_display();
    assert!(app.history_heard_original_for(&key).is_none());
}

#[test]
fn p3_19_close_detail_and_exit_join_retire_player_without_heard_or_data_loss() {
    for close_detail in [false, true] {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let old = HistoryWorker::for_store(app.storage.as_ref().unwrap())
            .unwrap()
            .load_saved(&key.target.id)
            .unwrap()
            .trial()
            .clone();
        let probe = p3_backend(app, false);
        app.request_history_playback(&key).unwrap();
        p3_poll_until(app, |_| probe.calls().contains(&"play"));
        if close_detail {
            app.close_history_detail();
        }
        app.join_history_playback_fixture();
        for required in ["pause", "rewind", "close", "drop"] {
            assert_eq!(
                probe
                    .calls()
                    .iter()
                    .filter(|&&call| call == required)
                    .count(),
                1
            );
        }
        assert!(!probe.emit_ended());
        assert!(!probe.emit_failed());
        assert!(app.history_heard_original_for(&key).is_none());
        assert!(app
            .restore_runtime_evidence
            .history_playback_generation()
            .is_none());
        assert_eq!(
            HistoryWorker::for_store(app.storage.as_ref().unwrap())
                .unwrap()
                .load_saved(&key.target.id)
                .unwrap()
                .trial(),
            &old
        );
    }
}

#[test]
fn p3_20_backend_admission_counts_original_and_both_wav_copies() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    let retained = std::rc::Rc::new(std::cell::Cell::new(None));
    let capture_retained = retained.clone();
    let (sent, observed) = std::sync::mpsc::channel();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        retained: Some(Box::new(move |bytes| capture_retained.set(Some(bytes)))),
        before_backend: Some(Box::new(move |buffers| {
            sent.send(buffers).unwrap();
        })),
        ..Default::default()
    });
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| probe.calls().contains(&"play"));
    let buffers = observed
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    assert_eq!(Some(buffers.retained), retained.get());
    assert_eq!(buffers.original, WAV.len());
    assert_eq!(
        buffers.derived_wav, 0,
        "WAV aliases original; don't charge it as a separate allocation"
    );
    assert_eq!(buffers.writer_copy, WAV.len());
    assert_eq!(buffers.stream_copy, WAV.len());
    let total = [
        buffers.retained,
        buffers.original,
        buffers.derived_wav,
        buffers.writer_copy,
        buffers.stream_copy,
    ]
    .into_iter()
    .try_fold(0usize, |a, b| a.checked_add(b))
    .unwrap();
    assert!(total <= 64 * 1024 * 1024);
    app.cancel_history_playback();
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
}

#[test]
fn p3_21_separate_recording_and_qwen_audio_allocations_are_both_charged() {
    let mut charged = Vec::new();
    for mode in 0..3 {
        let mut f = PFixture::new_history();
        let app = f.app();
        let key = p3_saved_key(app);
        let mut additional = 0;
        if mode >= 1 {
            let bytes = WAV.to_vec();
            additional += bytes.capacity();
            app.wav = Some(bytes);
        }
        if mode >= 2 {
            let mut dialog = super::qwen_reading_ui::c0_qwen_owner_tests::bound(
                app.restore_runtime_evidence.clone(),
            );
            dialog.accept_recording(crate::media::CapturedRecording {
                wav: WAV.to_vec(),
                warning: None,
            });
            additional += dialog.raw_audio.as_ref().unwrap().capacity() + WAV.len();
            app.qwen_dialog = Some(dialog);
        }
        let observed = std::rc::Rc::new(std::cell::Cell::new(None));
        let capture = observed.clone();
        app.observe_next_history_playback(HistoryPlaybackTestHooks {
            retained: Some(Box::new(move |bytes| capture.set(Some(bytes)))),
            ..Default::default()
        });
        let probe = p3_backend(app, false);
        app.request_history_playback(&key).unwrap();
        p3_poll_until(app, |_| probe.calls().contains(&"play"));
        charged.push((
            observed.get().expect("actual JobControl construction"),
            additional,
        ));
        app.cancel_history_playback();
        p3_poll_until(app, |a| {
            a.restore_runtime_evidence
                .history_playback_generation()
                .is_none()
        });
    }
    assert!(charged[1].0 >= charged[0].0.checked_add(charged[1].1).unwrap());
    assert!(charged[2].0 >= charged[0].0.checked_add(charged[2].1).unwrap());
    assert!(
        charged[2].0 > charged[1].0,
        "second owner cannot reuse first owner's retention allowance"
    );
}

#[test]
fn p3_22_retained_vec_capacity_exhausts_budget_before_backend_creation() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let mut retained = Vec::with_capacity(64 * 1024 * 1024);
    retained.extend_from_slice(WAV);
    let capacity = retained.capacity();
    assert!(capacity >= 64 * 1024 * 1024);
    app.wav = Some(retained);
    let measured = std::rc::Rc::new(std::cell::Cell::new(None));
    let capture = measured.clone();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        retained: Some(Box::new(move |bytes| capture.set(Some(bytes)))),
        before_backend: Some(Box::new(|_| {
            panic!("exhausted capacity reached backend admission")
        })),
        ..Default::default()
    });
    let probe = p3_backend(app, false);
    let _ = app.request_history_playback(&key);
    p3_poll_until(app, |a| {
        a.restore_runtime_evidence
            .history_playback_generation()
            .is_none()
    });
    assert!(measured.get().unwrap() >= capacity);
    assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
    assert!(app.history_heard_original_for(&key).is_none());
    assert_eq!(app.wav.as_deref(), Some(WAV));
    assert_eq!(
        wordweave5::store::ProgressHistoryHead
            .read_current(app.storage.as_ref().unwrap())
            .unwrap(),
        Some(key.root)
    );
}

#[test]
fn p3_23_preplay_ended_is_not_heard_and_only_postplay_ended_can_complete() {
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_key(app);
    let probe = p3_backend(app, false);
    probe.set_snapshot_position(0.0);
    let (pre_tx, pre_rx) = std::sync::mpsc::channel();
    let (pre_release, pre_held) = std::sync::mpsc::channel();
    let (snapshot_tx, snapshot_rx) = std::sync::mpsc::channel();
    let (snapshot_release, snapshot_held) = std::sync::mpsc::channel();
    app.observe_next_history_playback(HistoryPlaybackTestHooks {
        before_play: Some(Box::new(move || {
            pre_tx.send(()).unwrap();
            pre_held
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        })),
        after_first_playback_snapshot: Some(Box::new(move || {
            snapshot_tx.send(()).unwrap();
            snapshot_held
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        })),
        ..Default::default()
    });
    app.request_history_playback(&key).unwrap();
    p3_poll_until(app, |_| pre_rx.try_recv().is_ok());
    assert!(!probe.calls().contains(&"play"));
    assert!(probe.emit_ended());
    pre_release.send(()).unwrap();
    // A premature Ended must not skip the normal active loop to finalization.
    p3_poll_until(app, |_| snapshot_rx.try_recv().is_ok());
    assert!(probe.calls().contains(&"play"));
    assert!(!probe.calls().contains(&"close"));
    assert!(app.history_heard_original_for(&key).is_none());
    assert!(probe.emit_ended());
    snapshot_release.send(()).unwrap();
    p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
    assert!(app.history_playback_issue_for(&key).is_none());
}

#[test]
fn p3_24_one_close_waits_for_handlers_and_join_then_resumes_normal_exit_checks() {
    for unsaved in [false, true] {
        let mut f = PFixture::new_history();
        let ctx = f.ctx.clone();
        let app = f.app();
        let key = p3_saved_key(app);
        if unsaved {
            app.annotation.text = "synthetic unsaved annotation".into();
        }
        let probe = p3_backend(app, true);
        let _held = P3Held(probe.clone());
        app.request_history_playback(&key).unwrap();
        p3_poll_until(app, |_| probe.calls().contains(&"play"));
        let first = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!app.handle_close(ctx));
        });
        let has_close = |output: &egui::FullOutput| {
            output.viewport_output.values().any(|v| {
                v.commands
                    .iter()
                    .any(|c| matches!(c, egui::ViewportCommand::Close))
            })
        };
        assert!(!has_close(&first));
        p3_poll_until(app, |_| probe.calls().contains(&"drop"));
        assert!(app.history_playback.close_pending());
        assert!(
            app.request_history_playback(&key).is_err(),
            "new playback while exit drain pending"
        );
        for _ in 0..3 {
            let output = super::harness_tests::frame(&ctx, app, false);
            assert!(!has_close(&output));
            assert!(app
                .restore_runtime_evidence
                .history_playback_generation()
                .is_some());
        }
        probe.release_ended();
        probe.release_failed();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let output = super::harness_tests::frame(&ctx, app, false);
            if unsaved {
                assert!(
                    !has_close(&output),
                    "uncommitted annotation was discarded by playback drain"
                );
                if app.exit_media_requested {
                    break;
                }
            } else if has_close(&output) {
                break;
            }
            assert!(
                std::time::Instant::now() < until,
                "single Close was never resumed after real drain"
            );
            p3_wait_turn(until);
        }
        assert!(!app.history_playback.close_pending());
        assert!(app
            .restore_runtime_evidence
            .history_playback_generation()
            .is_none());
        assert!(app.history_heard_original_for(&key).is_none());
        if unsaved {
            assert_eq!(app.annotation.text, "synthetic unsaved annotation");
        }
    }
}

#[test]
fn p3_25_sixty_second_audio_gets_finite_full_playback_window_after_slow_preparation() {
    let rate = 8_000u32;
    let data_bytes = rate * 60 * 2;
    let mut wav = WAV[..44].to_vec();
    wav[4..8].copy_from_slice(&(36 + data_bytes).to_le_bytes());
    wav[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    wav.resize(44 + data_bytes as usize, 0);
    let audio = qwen_audio::AudioInput::parse(wav).unwrap();
    assert_eq!(audio.info().frames, u64::from(rate) * 60);
    assert_eq!(audio.info().sample_rate, rate);
    let duration = std::time::Duration::from_secs_f64(
        audio.info().frames as f64 / audio.info().sample_rate as f64,
    );
    let prepared_at = std::time::Instant::now();
    let started_at = prepared_at + std::time::Duration::from_secs(59);
    let deadline = super::history_playback::playback_deadline(started_at, duration);
    assert_eq!(
        deadline.duration_since(started_at),
        std::time::Duration::from_secs(65)
    );
    assert!(deadline > prepared_at + std::time::Duration::from_secs(60));
    assert_eq!(
        super::history_playback::playback_deadline(started_at, std::time::Duration::from_secs(120)),
        deadline
    );
}

#[test]
fn p3_26_real_admission_checks_two_copy_boundary_and_saved_compressed_input() {
    const BUDGET: usize = 64 * 1024 * 1024;
    let verify_boundary = |original: usize, derived: usize, playback: usize| {
        let resident = original + derived + playback * 2;
        let spare = BUDGET.checked_sub(resident).unwrap();
        assert!(hist::jobs::JobControl::new(1, spare)
            .admit_history_playback(original, derived, playback)
            .is_ok());
        assert!(hist::jobs::JobControl::new(2, spare + 1)
            .admit_history_playback(original, derived, playback)
            .is_err());
        assert!(hist::jobs::JobControl::new(3, 0)
            .admit_history_playback(usize::MAX, derived, playback)
            .is_err());
    };
    verify_boundary(6 * 1024 * 1024, 11_520_044, 11_520_044);
    let bytes = include_bytes!("../../tools/qwen-audio/tests/fixtures/formats/tone.mp3");
    let audio =
        qwen_audio::AudioInput::decode(bytes.to_vec(), &tokio_util::sync::CancellationToken::new())
            .unwrap();
    assert_ne!(audio.bytes(), audio.playback_wav());
    let original = audio.bytes().len();
    let playback = audio.playback_wav().len();
    let expected = audio.playback_wav().to_vec();
    verify_boundary(original, playback, playback);
    let mut f = PFixture::new_history();
    let app = f.app();
    let key = p3_saved_audio(app, audio);
    let worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
    let report = worker.playback_input_until(
        &key,
        &hist::jobs::JobControl::new(4, 0),
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    );
    assert!(report.stopped && !report.cleanup_warning);
    let restored = report.audio.unwrap();
    assert_eq!(restored.bytes(), bytes);
    assert_eq!(restored.playback_wav(), expected);
    assert_ne!(restored.bytes().as_ptr(), restored.playback_wav().as_ptr());
    let rejected = worker.playback_input_until(
        &key,
        &hist::jobs::JobControl::new(5, BUDGET),
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    );
    assert!(rejected.audio.is_err() && rejected.stopped);
}

// Maximum synthetic codec fixture copied from qwen-audio's independent qualification.
fn p3_maximum_synthetic_mp3() -> Vec<u8> {
    const ORIGINAL: usize = 6 * 1024 * 1024;
    const FRAME_BYTES: usize = 384;
    const FRAMES: usize = 2500;
    let padding = ORIGINAL - 10 - FRAME_BYTES * FRAMES;
    let mut bytes = Vec::with_capacity(ORIGINAL);
    bytes.extend_from_slice(b"ID3\x03\x00\x00");
    bytes.extend_from_slice(&[
        ((padding >> 21) & 127) as u8,
        ((padding >> 14) & 127) as u8,
        ((padding >> 7) & 127) as u8,
        (padding & 127) as u8,
    ]);
    bytes.resize(10 + padding, 0);
    for _ in 0..FRAMES {
        bytes.extend_from_slice(&[0xff, 0xfb, 0x94, 0x00]);
        bytes.resize(bytes.len() + FRAME_BYTES - 4, 0);
    }
    assert_eq!(bytes.len(), ORIGINAL);
    bytes
}

#[test]
fn p3_27_maximum_saved_mp3_admits_exact_two_copy_budget_and_rejects_one_extra_byte() {
    const BUDGET: usize = 64 * 1024 * 1024;
    const ORIGINAL: usize = 6 * 1024 * 1024;
    const WAV_BYTES: usize = 11_520_044;
    const RESIDENT: usize = ORIGINAL + WAV_BYTES * 3;
    const RETAINED: usize = BUDGET - RESIDENT;
    let mut f = PFixture::new_history();
    let work = f.root.join("synthetic-max-qualification");
    std::fs::create_dir(&work).unwrap();
    let app = f.app();
    let original = p3_maximum_synthetic_mp3();
    // Independent positive control at the SMALLER decode budget. A following
    // one-byte rejection therefore cannot be excused by codec/assembly failure.
    let (qualified, stopped, warning) = qwen_audio::AudioInput::decode_for_saved_evaluation(
        original.clone(),
        &tokio_util::sync::CancellationToken::new(),
        std::time::Instant::now() + std::time::Duration::from_secs(60),
        &work,
        RESIDENT - 1,
        &mut |_| panic!("MP3 must not create a 3GP copy"),
    );
    assert!(stopped && !warning);
    let audio =
        qualified.expect("qualified maximum MP3 must decode below final copy admission boundary");
    assert_eq!(
        (
            audio.info().sample_rate,
            audio.info().channels,
            audio.info().frames
        ),
        (48_000, 2, 2_880_000)
    );
    assert_eq!(audio.info().duration_seconds, 60.0);
    assert_eq!(audio.bytes(), original);
    assert_eq!(audio.playback_wav().len(), WAV_BYTES);
    assert_ne!(audio.bytes().as_ptr(), audio.playback_wav().as_ptr());
    let expected_wav = Arc::new(audio.playback_wav().to_vec());
    let key = p3_saved_audio(app, audio);
    let worker = HistoryWorker::for_store(app.storage.as_ref().unwrap()).unwrap();
    for shortage in [0, 1] {
        let report = worker.playback_input_until(
            &key,
            &hist::jobs::JobControl::new(100 + shortage as u64, RETAINED + shortage),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        assert!(report.stopped && !report.cleanup_warning);
        if shortage == 0 {
            let restored = report
                .audio
                .expect("exact two-copy budget must admit saved maximum MP3");
            assert_eq!(restored.bytes(), original);
            assert_eq!(restored.playback_wav(), expected_wav.as_slice());
        } else {
            assert!(
                matches!(
                    report.audio,
                    Err(hist::jobs::LocalFailure::Analysis(
                        acoustic_analysis::AnalysisErrorKind::ResourceLimit
                    ))
                ),
                "expected final copy admission rejection, not decode/history failure"
            );
        }
    }
    // App/worker/backend cross-check using a real retained Vec, not an injected
    // budget setter. Fixture oracle buffers above are external test evidence.
    for shortage in [0, 1] {
        let retained = RETAINED + shortage;
        let mut held = Vec::with_capacity(retained);
        held.extend_from_slice(WAV);
        assert_eq!(held.capacity(), retained);
        app.wav = Some(held);
        let observed = std::rc::Rc::new(std::cell::Cell::new(None));
        let capture = observed.clone();
        let admissions = Arc::new(AtomicUsize::new(0));
        let count = admissions.clone();
        app.observe_next_history_playback(HistoryPlaybackTestHooks {
            retained: Some(Box::new(move |actual| {
                assert_eq!(actual, retained);
                capture.set(Some(actual));
            })),
            before_backend: Some(Box::new(move |buffers| {
                assert_eq!(shortage, 0, "over-budget input reached backend admission");
                assert_eq!(
                    (
                        buffers.original,
                        buffers.derived_wav,
                        buffers.writer_copy,
                        buffers.stream_copy
                    ),
                    (ORIGINAL, WAV_BYTES, WAV_BYTES, WAV_BYTES)
                );
                count.fetch_add(1, Ordering::SeqCst);
            })),
            ..Default::default()
        });
        let case = Case::default();
        let probe = case.probe.clone();
        probe.set_snapshot_position(0.0);
        let expected = expected_wav.clone();
        observe_next_history_wav(app, case, move |wav, rate| {
            assert_eq!(shortage, 0);
            assert_eq!(wav, expected.as_slice());
            assert_eq!(rate, 1.0);
        });
        app.request_history_playback(&key).unwrap();
        if shortage == 0 {
            p3_poll_until(app, |_| probe.calls().contains(&"play"));
            assert_eq!(admissions.load(Ordering::SeqCst), 1);
            assert!(probe.emit_ended());
            p3_poll_until(app, |a| a.history_heard_original_for(&key).is_some());
        } else {
            p3_poll_until(app, |a| {
                a.restore_runtime_evidence
                    .history_playback_generation()
                    .is_none()
            });
            assert_eq!(admissions.load(Ordering::SeqCst), 0);
            assert_eq!(probe.creates.load(Ordering::SeqCst), 0);
            assert!(app.history_heard_original_for(&key).is_none());
            assert!(app.history_playback_issue_for(&key).is_some());
        }
        assert_eq!(observed.get(), Some(retained));
        assert_eq!(app.wav.as_deref(), Some(WAV));
    }
    assert_eq!(
        worker.load_saved(&key.target.id).unwrap().audio_hash(),
        &p3_hash(&original)
    );
    assert_eq!(
        wordweave5::store::ProgressHistoryHead
            .read_current(app.storage.as_ref().unwrap())
            .unwrap(),
        Some(key.root)
    );
}
