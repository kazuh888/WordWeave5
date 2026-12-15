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
}
impl PFixture {
    fn new() -> Self {
        let (ctx, app, root) = super::harness_tests::fixture();
        Self {
            ctx,
            app: Some(app),
            root,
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
            drop(self.app.take());
            // root is owned exclusively by the synthetic harness fixture.
            assert!(self.root.is_absolute() && self.root.starts_with(std::env::temp_dir()));
            std::fs::remove_dir_all(&self.root)
        }));
        match cleanup {
            Ok(Ok(())) => {}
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
        std::thread::yield_now();
    }
    assert_eq!(evidence.test_host_workers(), (1, false));
    // P3 must request a real saved DetailKey HERE and prove history create/play
    // stays zero. This case independently establishes result-vs-join fixture.
    release.send(()).unwrap();
    while evidence.test_host_workers().0 != 0 {
        assert!(std::time::Instant::now() < deadline);
        evidence.collect_finished();
        std::thread::yield_now();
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
