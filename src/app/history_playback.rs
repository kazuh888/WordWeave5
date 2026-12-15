//! Playback has one UI owner and one independently joined native worker.
use super::{media, WordApp};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    mpsc::{self, Receiver},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use wordweave5::audio_history::jobs::{DetailKey, HeardOriginalTarget, HistoryWorker, JobControl};

const WAITING: u8 = 0;
const GRANTED: u8 = 1;
const STARTED: u8 = 2;
const CANCELLED: u8 = 3;
const WAIT: Duration = Duration::from_millis(20);
const MAX_ORIGINAL_DURATION: Duration = Duration::from_secs(60);
const PLAYBACK_GRACE: Duration = Duration::from_secs(5);
const LOST: &str = "履歴の原音の停止または解放を確認できません。";

pub(super) fn playback_deadline(started_at: Instant, duration: Duration) -> Instant {
    started_at + duration.min(MAX_ORIGINAL_DURATION) + PLAYBACK_GRACE
}

struct Heard {
    detail: DetailKey,
    display: u64,
    generation: u64,
    input: HeardOriginalTarget,
}

struct PlaybackIssue {
    detail: DetailKey,
    display: u64,
    message: String,
}

struct Run {
    detail: DetailKey,
    display: u64,
    generation: u64,
    attempt: Option<media::SpeakerAttempt>,
    witness: media::SpeakerWitness,
    events: Arc<media::HistoryMediaEvents>,
    cancelled: bool,
    started_key: Option<Heard>,
    worker: Option<Worker>,
    completed: Option<Completion>,
    #[cfg(test)]
    test_run: TestRun,
    #[cfg(test)]
    retained_observer: Option<Box<dyn FnOnce(usize)>>,
}

struct Worker {
    decoded: Receiver<HeardOriginalTarget>,
    handle: JoinHandle<Completion>,
    start: Arc<AtomicU8>,
    control: JobControl,
}

struct Completion {
    decode_stopped: bool,
    cleanup_warning: bool,
    progress: bool,
    outcome: Result<(), String>,
}

impl Completion {
    fn no_player(outcome: Result<(), String>) -> Self {
        Self {
            decode_stopped: true,
            cleanup_warning: false,
            progress: false,
            outcome,
        }
    }
}

impl Run {
    fn cancel(&mut self) {
        self.cancelled = true;
        if let Some(worker) = &self.worker {
            worker.start.store(CANCELLED, Ordering::Release);
            worker.control.cancel();
            worker.handle.thread().unpark();
        }
    }

    fn abandon(&mut self, outcome: Result<(), String>) {
        if let Some(attempt) = self.attempt.take() {
            attempt.abandon_untransferred();
            self.completed = Some(Completion::no_player(outcome));
        }
    }
}

#[derive(Default)]
pub(super) struct HistoryPlayback {
    display: u64,
    generation: u64,
    run: Option<Run>,
    queued: Option<DetailKey>,
    heard: Option<Heard>,
    issue: Option<PlaybackIssue>,
    close_pending: bool,
    pub(super) loss: Option<&'static str>,
    #[cfg(test)]
    wav: Option<TestWav>,
    #[cfg(test)]
    hooks: HistoryPlaybackTestHooks,
}

impl HistoryPlayback {
    pub(super) fn defer_close(&mut self) {
        self.close_pending = true;
    }

    pub(super) fn close_pending(&self) -> bool {
        self.close_pending
    }

    pub(super) fn take_deferred_close_if_ready(&mut self) -> bool {
        if self.close_pending && !self.needs_close_drain() {
            self.close_pending = false;
            return true;
        }
        false
    }

    pub(super) fn busy(&self) -> bool {
        self.run.is_some()
    }

    pub(super) fn needs_close_drain(&self) -> bool {
        self.run.as_ref().is_some_and(|r| {
            let contents = r.witness.observation();
            r.worker.is_some()
                || contents.handler == media::SpeakerHandler::Held
                || contents.player == media::SpeakerPlayer::Held
        })
    }
}

#[cfg(test)]
#[derive(Default)]
pub(in crate::app) struct HistoryPlaybackTestHooks {
    pub(in crate::app) after_registration: Option<Box<dyn FnOnce(&mut WordApp)>>,
    pub(in crate::app) before_play: Option<Box<dyn FnOnce() + Send>>,
    pub(in crate::app) after_first_playback_snapshot: Option<Box<dyn FnOnce() + Send>>,
    pub(in crate::app) after_final_snapshot: Option<Box<dyn FnOnce() + Send>>,
    pub(in crate::app) after_release_before_return: Option<Box<dyn FnOnce() + Send>>,
    pub(in crate::app) fail_spawn: bool,
    pub(in crate::app) retained: Option<Box<dyn FnOnce(usize)>>,
    pub(in crate::app) before_backend: Option<Box<dyn FnOnce(PlaybackBuffers) + Send>>,
}

#[cfg(test)]
#[derive(Default)]
struct TestRun {
    wav: Option<TestWav>,
    before_play: Option<Box<dyn FnOnce() + Send>>,
    after_first_playback_snapshot: Option<Box<dyn FnOnce() + Send>>,
    after_final_snapshot: Option<Box<dyn FnOnce() + Send>>,
    after_release_before_return: Option<Box<dyn FnOnce() + Send>>,
    fail_spawn: bool,
    before_backend: Option<Box<dyn FnOnce(PlaybackBuffers) + Send>>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) struct PlaybackBuffers {
    pub retained: usize,
    pub original: usize,
    pub derived_wav: usize,
    pub writer_copy: usize,
    pub stream_copy: usize,
}

#[cfg(test)]
struct TestWav {
    case: media::c0_speaker_tests::Case,
    inspect: Box<dyn FnOnce(&[u8], f64) + Send>,
}

#[cfg(test)]
pub(in crate::app) fn observe_next_history_wav(
    app: &mut WordApp,
    case: media::c0_speaker_tests::Case,
    inspect: impl FnOnce(&[u8], f64) + Send + 'static,
) {
    assert!(app.history_playback.wav.is_none());
    app.history_playback.wav = Some(TestWav {
        case,
        inspect: Box::new(inspect),
    });
}

impl WordApp {
    #[cfg(test)]
    pub(in crate::app) fn observe_next_history_playback(
        &mut self,
        hooks: HistoryPlaybackTestHooks,
    ) {
        self.history_playback.hooks = hooks;
    }

    pub(super) fn request_history_playback(&mut self, detail: &DetailKey) -> Result<(), String> {
        self.check_history_playback_request(detail)?;
        self.history_playback.heard = None;
        self.history_playback.issue = None;
        if let Some(run) = &mut self.history_playback.run {
            run.cancel();
            self.history_playback.queued = Some(detail.clone());
            return Ok(());
        }
        let generation = self
            .history_playback
            .generation
            .checked_add(1)
            .filter(|generation| *generation < u64::MAX)
            .ok_or("履歴の再生番号を確定できません。")?;
        self.restore_runtime_evidence
            .reserve_history_playback(generation)?;
        self.history_playback.generation = generation;
        let attempt = media::SpeakerAttempt::new();
        #[cfg(test)]
        let hooks = std::mem::take(&mut self.history_playback.hooks);
        self.history_playback.run = Some(Run {
            generation,
            display: self.history_playback.display,
            detail: detail.clone(),
            witness: attempt.witness(),
            attempt: Some(attempt),
            events: Arc::default(),
            started_key: None,
            worker: None,
            completed: None,
            cancelled: false,
            #[cfg(test)]
            test_run: TestRun {
                wav: self.history_playback.wav.take(),
                before_play: hooks.before_play,
                after_first_playback_snapshot: hooks.after_first_playback_snapshot,
                after_final_snapshot: hooks.after_final_snapshot,
                after_release_before_return: hooks.after_release_before_return,
                fail_spawn: hooks.fail_spawn,
                before_backend: hooks.before_backend,
            },
            #[cfg(test)]
            retained_observer: hooks.retained,
        });
        #[cfg(test)]
        if let Some(after_registration) = hooks.after_registration {
            after_registration(self);
        }
        let shared_stopped = self.stop_speech();
        let qwen_stopped = self
            .qwen_dialog
            .as_mut()
            .is_none_or(|dialog| dialog.stop_playback());
        if !shared_stopped || !qwen_stopped {
            let run = self
                .history_playback
                .run
                .as_mut()
                .expect("registered playback");
            run.cancel();
            run.abandon(Err(LOST.into()));
            self.history_playback
                .loss
                .get_or_insert("Prior playback stop unavailable");
            return Err(LOST.into());
        }
        self.poll_history_playback();
        Ok(())
    }

    pub(super) fn cancel_history_playback(&mut self) {
        let owner = &mut self.history_playback;
        owner.heard = None;
        owner.queued = None;
        if let Some(run) = &mut owner.run {
            run.cancel();
        }
    }

    pub(super) fn invalidate_history_playback_display(&mut self) {
        self.cancel_history_playback();
        self.history_playback.issue = None;
        match self.history_playback.display.checked_add(1) {
            Some(generation) if generation < u64::MAX => self.history_playback.display = generation,
            _ => {
                self.history_playback
                    .loss
                    .get_or_insert("History playback display exhausted");
            }
        }
        self.restore_runtime_evidence.history_transition();
    }

    fn current_playback_root(&self, key: &DetailKey) -> bool {
        self.storage
            .as_ref()
            .and_then(|storage| HistoryWorker::for_store(storage).ok())
            .is_some_and(|worker| worker.playback_root_matches(key).ok() == Some(true))
    }

    fn check_history_playback_request(&self, key: &DetailKey) -> Result<(), String> {
        let evidence = &self.restore_runtime_evidence;
        if self.history_playback.loss.is_some()
            || self.observe_history_jobs().loss.is_some()
            || self.speaker.restore_observation().lost
            || !self
                .speaker
                .history_output_matches(evidence.history_output())
            || self
                .qwen_dialog
                .as_ref()
                .is_some_and(|d| !d.runtime_evidence_matches(evidence))
        {
            return Err(LOST.into());
        }
        if self.history_playback.close_pending()
            || self.backup_confirmation_open()
            || self.recorder.is_some()
            || self.fatal.is_some()
            || self
                .qwen_dialog
                .as_ref()
                .is_some_and(|d| d.history_playback_input_busy())
            || self.history_worker_has_media_allocations()
            || evidence
                .history_recorded_output_pending()
                .map_err(|_| LOST)?
        {
            return Err("処理中の音声が解放されてから、もう一度再生してください。".into());
        }
        if !self.current_playback_root(key) {
            return Err("原音の表示が変更されました。".into());
        }
        Ok(())
    }

    pub(super) fn history_heard_original_for(
        &self,
        key: &DetailKey,
    ) -> Option<&HeardOriginalTarget> {
        let heard = self.history_heard_original_for_display(key)?;
        self.current_playback_root(key).then_some(heard)
    }

    pub(super) fn history_heard_original_for_display(
        &self,
        key: &DetailKey,
    ) -> Option<&HeardOriginalTarget> {
        let owner = &self.history_playback;
        let heard = owner.heard.as_ref()?;
        (owner.loss.is_none()
            && owner.display == heard.display
            && owner.generation == heard.generation
            && &heard.detail == key
            && self.progress.audio_history.as_ref() == Some(&key.root))
        .then_some(&heard.input)
    }

    pub(super) fn history_playback_issue_for_display(&self, key: &DetailKey) -> Option<&str> {
        let issue = self.history_playback.issue.as_ref()?;
        (issue.display == self.history_playback.display
            && &issue.detail == key
            && self.progress.audio_history.as_ref() == Some(&key.root))
        .then_some(issue.message.as_str())
    }

    #[cfg(test)]
    pub(super) fn history_playback_issue_for(&self, key: &DetailKey) -> Option<&str> {
        let issue = self.history_playback_issue_for_display(key)?;
        self.current_playback_root(key).then_some(issue)
    }

    pub(super) fn poll_history_playback(&mut self) {
        if self.history_playback.run.is_none() {
            return;
        }
        self.speaker.collect_retired();
        self.restore_runtime_evidence.collect_finished();
        // Observe registered owners before temporarily lifting this run out.
        let history_lost = self.observe_history_jobs().loss.is_some();
        let mut run = self.history_playback.run.take().expect("observed playback");
        let shared = self.speaker.restore_observation();
        let prior = self.restore_runtime_evidence.history_prior_output_pending();
        if shared.lost
            || history_lost
            || prior.is_err()
            || self.restore_runtime_evidence.history_playback_generation() != Some(run.generation)
        {
            self.history_playback
                .loss
                .get_or_insert("History prior playback ownership unavailable");
            run.cancel();
        }
        if run.display != self.history_playback.display {
            run.cancel();
        }
        let prior_pending = shared.active || shared.retiring || prior != Ok(false);
        if run.attempt.is_some() {
            if run.cancelled {
                run.abandon(Ok(()));
            } else if !prior_pending && !self.history_browse_blocks_playback() {
                if let Err(error) = self.spawn_history_playback_worker(&mut run) {
                    run.abandon(Err(error));
                }
            }
        }
        if let Some(worker) = &run.worker {
            if let Ok(input) = worker.decoded.try_recv() {
                if !run.cancelled
                    && !prior_pending
                    && input.root == run.detail.root
                    && input.target == run.detail.target
                    && self.current_playback_root(&run.detail)
                {
                    run.started_key = Some(Heard {
                        generation: run.generation,
                        display: run.display,
                        detail: run.detail.clone(),
                        input,
                    });
                    let _ = worker.start.compare_exchange(
                        WAITING,
                        GRANTED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    worker.handle.thread().unpark();
                } else {
                    run.cancel();
                }
            }
        }
        if run.worker.as_ref().is_some_and(|w| w.handle.is_finished()) {
            let worker = run.worker.take().expect("finished playback");
            match worker.handle.join() {
                Ok(result) => run.completed = Some(result),
                Err(_) => {
                    self.history_playback
                        .loss
                        .get_or_insert("History playback worker panicked");
                }
            }
        }

        let witness = run.witness.observation();
        if (witness.failed()
            || run.events.unknown()
            || run.completed.as_ref().is_some_and(|r| !r.decode_stopped)
            || (run.completed.is_some() && witness.start == media::SpeakerStart::Pending))
            && self.history_playback.loss.is_none()
        {
            self.history_playback.loss = Some("History playback release evidence unknown");
            self.notify_error(LOST.into());
        }
        if prior_pending
            || self.history_playback.loss.is_some()
            || !witness.released()
            || run.completed.is_none()
        {
            self.history_playback.run = Some(run);
            return;
        }
        if !self
            .restore_runtime_evidence
            .release_history_playback(run.generation)
        {
            self.history_playback
                .loss
                .get_or_insert("History playback reservation release failed");
            self.history_playback.run = Some(run);
            return;
        }
        let completed = run.completed.take().expect("joined playback");
        let current = !run.cancelled
            && run.display == self.history_playback.display
            && self.current_playback_root(&run.detail);
        if current {
            let failure = completed.outcome.err().or_else(|| {
                run.events
                    .failed()
                    .then(|| "履歴の原音の再生に失敗しました。".to_owned())
            });
            if let Some(error) = failure {
                self.history_playback.issue = Some(PlaybackIssue {
                    detail: run.detail.clone(),
                    display: run.display,
                    message: error.clone(),
                });
                self.notify_error(error);
            } else if !completed.cleanup_warning && (completed.progress || run.events.ended()) {
                self.history_playback.heard = run.started_key;
            }
        }
        if completed.cleanup_warning {
            self.notify_warning("原音変換用の一時領域が残っています。");
        }
        if let Some(detail) = self.history_playback.queued.take() {
            if let Err(error) = self.request_history_playback(&detail) {
                self.notify_error(error);
            }
        }
    }

    fn spawn_history_playback_worker(&mut self, run: &mut Run) -> Result<(), String> {
        let storage = self
            .storage
            .as_ref()
            .ok_or("音読履歴の保存先がありません。")?;
        let reader =
            HistoryWorker::for_store(storage).map_err(|_| "音読履歴の保存先を確認できません。")?;
        let retained = self
            .history_playback_retained_bytes()
            .ok_or("原音再生のメモリ予算を超えました。")?;
        let control = JobControl::new(run.generation, retained);
        #[cfg(test)]
        let test_run = std::mem::take(&mut run.test_run);
        #[cfg(test)]
        {
            if let Some(observe) = run.retained_observer.take() {
                observe(retained);
            }
            if test_run.fail_spawn {
                return Err("原音の再生処理を開始できません。".into());
            }
        }
        let (send_attempt, receive_attempt) = mpsc::channel();
        let (ready, decoded) = mpsc::channel();
        let start = Arc::new(AtomicU8::new(WAITING));
        let shared_start = start.clone();
        let shared_control = control.clone();
        let detail = run.detail.clone();
        let events = run.events.clone();
        let handle = thread::Builder::new()
            .name("history-original-playback".into())
            .spawn(move || {
                let Ok(attempt) = receive_attempt.recv() else {
                    return Completion::no_player(Err("原音の再生権を受け取れません。".into()));
                };
                run_worker(
                    reader,
                    detail,
                    retained,
                    shared_control,
                    shared_start,
                    ready,
                    attempt,
                    events,
                    #[cfg(test)]
                    test_run,
                )
            })
            .map_err(|_| "原音の再生処理を開始できません。")?;
        let attempt = run.attempt.take().expect("registered playback attempt");
        if let Err(mpsc::SendError(attempt)) = send_attempt.send(attempt) {
            attempt.abandon_untransferred();
        }
        run.worker = Some(Worker {
            decoded,
            handle,
            start,
            control,
        });
        Ok(())
    }

    pub(super) fn stop_history_playback_on_exit(&mut self) {
        self.cancel_history_playback();
        if let Some(run) = &mut self.history_playback.run {
            if let Some(worker) = run.worker.take() {
                match worker.handle.join() {
                    Ok(completed) => run.completed = Some(completed),
                    Err(_) => {
                        self.history_playback
                            .loss
                            .get_or_insert("History playback worker panicked");
                    }
                }
            }
        }
        self.poll_history_playback();
    }

    #[cfg(test)]
    pub(in crate::app) fn join_history_playback_fixture(&mut self) {
        self.stop_history_playback_on_exit();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    reader: HistoryWorker,
    detail: DetailKey,
    retained: usize,
    control: JobControl,
    start: Arc<AtomicU8>,
    decoded: mpsc::Sender<HeardOriginalTarget>,
    attempt: media::SpeakerAttempt,
    events: Arc<media::HistoryMediaEvents>,
    #[cfg(test)] mut test: TestRun,
) -> Completion {
    let identity = attempt.identity();
    let preparation_deadline = Instant::now() + acoustic_analysis::AnalysisLimits::v1().wall_time;
    let report = reader.playback_input_until(&detail, &control, preparation_deadline);
    let mut result = Completion {
        decode_stopped: report.stopped,
        cleanup_warning: report.cleanup_warning,
        progress: false,
        outcome: Ok(()),
    };
    result.outcome = (|| {
        let mut unstarted = Some(attempt);
        // Any preflight abandonment has actual custody of the unstarted attempt.
        let admitted = (|| {
            let input = report
                .audio
                .map_err(|_| "保存済みの原音を読み込めません。")?;
            if !result.decode_stopped || result.cleanup_warning {
                return Err("原音変換の後片付けを確認できません。".to_owned());
            }
            let target = reader
                .playback_target(&detail)
                .map_err(|_| "原音の保存先が変わりました。")?;
            decoded
                .send(target)
                .map_err(|_| "原音の再生確認を終了しました。")?;
            while start.load(Ordering::Acquire) == WAITING && Instant::now() < preparation_deadline
            {
                thread::park_timeout(WAIT);
            }
            if start.load(Ordering::Acquire) != GRANTED || Instant::now() >= preparation_deadline {
                return Err("原音の再生を取り消しました。".into());
            }
            Ok(input)
        })();
        let audio = match admitted {
            Ok(audio) => audio,
            Err(error) => {
                unstarted
                    .take()
                    .expect("untransferred native start")
                    .abandon_untransferred();
                return Err(error);
            }
        };
        let wav = audio.playback_wav();
        #[cfg(test)]
        if let Some(observe) = test.before_backend.take() {
            let original = audio.bytes();
            observe(PlaybackBuffers {
                retained,
                original: original.len(),
                derived_wav: if std::ptr::eq(original, wav) {
                    0
                } else {
                    wav.len()
                },
                writer_copy: wav.len(),
                stream_copy: wav.len(),
            });
        }
        #[cfg(not(test))]
        let _retained = retained;
        let before_start = || {
            #[cfg(test)]
            if let Some(before_play) = test.before_play.take() {
                before_play();
            }
            if Instant::now() >= preparation_deadline
                || reader.playback_root_matches(&detail).ok() != Some(true)
            {
                return Err("原音の保存先または再生要求が変わりました。".into());
            }
            start
                .compare_exchange(GRANTED, STARTED, Ordering::AcqRel, Ordering::Acquire)
                .map(|_| ())
                .map_err(|_| "原音の再生を取り消しました。".into())
        };
        let attempt = unstarted.take().expect("native start");
        #[cfg(test)]
        let player = {
            let fixture = test
                .wav
                .take()
                .expect("no history WAV fixture; native playback forbidden in tests");
            // Capture only the before-play field, leaving fixture and later hooks available.
            media::c0_speaker_tests::synthetic_history_wav(
                attempt,
                wav,
                fixture.case,
                fixture.inspect,
                events.clone(),
                before_start,
            )
        };
        #[cfg(not(test))]
        let player = attempt.play_history_wav(wav, events.clone(), before_start);
        let mut player = player?;
        let duration = Duration::from_secs_f64(audio.info().duration_seconds);
        let deadline = playback_deadline(Instant::now(), duration);
        drop(audio);
        let matched = player.tracked_identity().as_ref() == Some(&identity);
        let mut played = if matched {
            Ok(())
        } else {
            Err("原音の再生個体を確認できません。".into())
        };
        while played.is_ok()
            && start.load(Ordering::Acquire) == STARTED
            && !events.ended()
            && !events.failed()
            && Instant::now() < deadline
        {
            match player.snapshot() {
                Ok(state) => {
                    result.progress |=
                        state.position_seconds.is_finite() && state.position_seconds > 0.0
                }
                Err(error) => played = Err(error),
            }
            #[cfg(test)]
            if let Some(after) = test.after_first_playback_snapshot.take() {
                after();
            }
            if played.is_ok() && !events.ended() && !events.failed() {
                thread::park_timeout(WAIT);
            }
        }
        if matched && played.is_ok() {
            match player.snapshot() {
                Ok(state) => {
                    result.progress |=
                        state.position_seconds.is_finite() && state.position_seconds > 0.0
                }
                Err(error) => played = Err(error),
            }
        }
        if played.is_ok()
            && start.load(Ordering::Acquire) == STARTED
            && !events.ended()
            && !events.failed()
            && Instant::now() >= deadline
        {
            played = Err("原音の再生の終了を確認できませんでした。".into());
        }
        #[cfg(test)]
        if let Some(after) = test.after_final_snapshot.take() {
            after();
        }
        let stopped = player.stop_and_release();
        if !matched {
            events.mark_unknown();
        }
        #[cfg(test)]
        if let Some(after_release) = test.after_release_before_return.take() {
            after_release();
        }
        played.and(stopped)
    })();
    result
}
