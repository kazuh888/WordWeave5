//! Session-only reading dialog. A decoder may use a short-lived 3GP inspection copy.
//! Paid sends originate only from its send button.
// BEGIN ET2-P01 AUTHOR TESTS
#[cfg(test)]
mod trial_egress_tests {
    use super::*;
    use crate::{
        ai::trial_egress::{self, Entry as Egress, Watch},
        media::early_trial_startup_tests::isolated,
    };
    use preview_data::{audio, Reply, Store, Wire};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct OwnedDialog(QwenDialog);
    impl Drop for OwnedDialog {
        fn drop(&mut self) {
            self.0.finish_egress_test();
            qwen_audio::shutdown_audio_jobs();
        }
    }
    fn entry() -> Entry {
        wordweave5::model::parse_deck("id\tbase\tmeaning\tlevel\tbusiness\televated\tregister\tusage\tcontext\texample\ttranslation\tanswers\tquestion\texplanation\ttag\net_qwen\tbright\t明るい\t中学\tbright\tbright\t標準\t合成用法\t合成状況\tThe sun is ___.\t太陽は明るい。\tbright\t合成質問\t合成解説\t合成\n").unwrap().remove(0)
    }
    fn assert_counts(watch: &Watch, send: usize) {
        let snapshot = watch.snapshot().ok().expect("live snapshot");
        assert_eq!(snapshot.calls(Egress::QwenSend), send);
        for entry in [
            Egress::CodexCheck,
            Egress::CodexChat,
            Egress::CodexMaterial,
            Egress::CodexGenerate,
            Egress::CodexReadInk,
            Egress::CodexTranscribe,
            Egress::QwenProbe,
        ] {
            assert_eq!(snapshot.calls(entry), 0);
        }
    }
    fn send(dialog: &mut QwenDialog) {
        dialog
            .controller
            .set_audio("synthetic.wav".into(), audio())
            .unwrap();
        let prepared = dialog.controller.prepare().unwrap();
        dialog.dispatch_frame(&[QwenAction::Send(prepared.id)], &egui::Context::default());
        #[cfg(not(feature = "early-trial"))]
        {
            assert!(
                dialog.runtime.is_none(),
                "normal unsaved Send is rejected before runtime creation"
            );
            assert_eq!(dialog.controller.view().phase, ReadingPhase::Confirming);
            // Still cross the real retained transport lease, executor and egress refusal.
            c0_qwen_owner_tests::send_on_owned_runtime_fixture(dialog, prepared.id).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            dialog.controller.poll();
            if dialog.controller.view().phase != ReadingPhase::Running {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "synthetic rejection result deadline"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let view = dialog.controller.view();
        assert_eq!(view.phase, ReadingPhase::Failed);
        let error = view.error.expect("existing conservative transport error");
        assert_eq!(error.code(), ErrorCode::Network);
        assert_eq!(error.disposition(), SendDisposition::MayHaveBeenSent);
        assert_eq!(view.disposition, SendDisposition::MayHaveBeenSent);
    }
    #[test]
    fn etp01_qwen_inner_send_counts_once_and_never_reaches_wire() {
        isolated("app::qwen_reading_ui::trial_egress_tests::etp01_qwen_inner_send_counts_once_and_never_reaches_wire", |_| {
            let store = Store::configured();
            let watch = trial_egress::watch(store.clone()).ok().unwrap();
            let wire = Wire::new(Reply::Pending);
            let mut dialog = OwnedDialog(QwenDialog::new(&entry(), store, wire.clone()).unwrap());
            assert_counts(&watch, 0);
            send(&mut dialog.0);
            // Receiver completion is deliberately followed by synchronous Runtime destruction.
            dialog.0.finish_egress_test();
            assert!(dialog.0.runtime.is_none());
            qwen_audio::shutdown_audio_jobs();
            assert_counts(&watch, 1);
            assert_eq!(wire.count(), 0);
            drop(dialog);
        });
    }
    #[test]
    fn etp01_retained_dialog_after_watch_drop_still_blocks_inner_send() {
        isolated("app::qwen_reading_ui::trial_egress_tests::etp01_retained_dialog_after_watch_drop_still_blocks_inner_send", |_| {
            let store = Store::configured();
            let owner = trial_egress::watch(store.clone()).ok().unwrap();
            let wire = Wire::new(Reply::Pending);
            let mut dialog = OwnedDialog(QwenDialog::new(&entry(), store.clone(), wire.clone()).unwrap());
            drop(owner); // Deliberate lifetime boundary: only this Ended control may do this.
            let next = trial_egress::watch(store).ok().unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| send(&mut dialog.0)));
            dialog.0.finish_egress_test();
            qwen_audio::shutdown_audio_jobs();
            assert_eq!(wire.count(), 0);
            assert_counts(&next, 0);
            drop(dialog);
            if let Err(panic) = result { std::panic::resume_unwind(panic); }
        });
    }
    #[test]
    fn etp01_panic_cleanup_waits_for_runtime_before_watch_release() {
        isolated("app::qwen_reading_ui::trial_egress_tests::etp01_panic_cleanup_waits_for_runtime_before_watch_release", |_| {
            let store = Store::configured();
            let watch = trial_egress::watch(store.clone()).ok().unwrap();
            let wire = Wire::new(Reply::Pending);
            let completed = Arc::new(AtomicBool::new(false));
            let flag = completed.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut dialog = OwnedDialog(QwenDialog::new(&entry(), store, wire.clone()).unwrap());
                send(&mut dialog.0);
                // A blocking worker outlives the received rejection. Runtime drop must wait for it.
                dialog.0.runtime.as_ref().unwrap().spawn_blocking(move || {
                    std::thread::sleep(Duration::from_millis(30));
                    flag.store(true, Ordering::SeqCst);
                });
                panic!("synthetic assertion unwind after send");
            }));
            assert!(result.is_err());
            assert!(completed.load(Ordering::SeqCst), "runtime synchronously joined blocking worker");
            assert_eq!(wire.count(), 0);
            assert_counts(&watch, 1);
            drop(watch);
            assert!(trial_egress::watch(Store::new(None)).is_ok());
        });
    }
}
// END ET2-P01 AUTHOR TESTS
use super::{
    backup_ui::{
        AudioLoadDisposition, MediaOwnerKind, RecorderDisposition, RetirementRecordOutcome,
        RuntimeIdentity, RuntimeTransition,
    },
    controls::{Button, UiControls},
    WordApp,
};
use crate::media::{
    CapturedRecording, Recorder, RecorderAttempt, RecorderIdentity, RecorderOutcome, Speaker,
    SpeakerAttempt, SpeakerIdentity,
};
use eframe::egui;
use qwen_audio::{
    AudioLoadJob, CredentialStore, ErrorCode, ReqwestTransport, SafeError, SendDisposition,
    Transport,
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use wordweave5::{
    model::Entry,
    qwen_reading::{
        PreparedId, PreparedPreview, ReadingController, ReadingPhase, ReadingTarget, ReadingView,
    },
};

pub(super) enum QwenAction {
    Cancel,
    Close,
    ViewportClose,
    Send(PreparedId),
    Restart,
    GoToSettings,
    StartRecording,
    FinishRecording,
    CancelRecording,
    ChooseAudio,
    Play,
    StopPlayback,
}

#[cfg(not(feature = "early-trial"))]
use super::history_jobs::ui::Selection;
#[derive(Clone)]
pub(super) struct QwenRuntimeSnapshot {
    pub(super) controller: wordweave5::qwen_reading::ReadingRuntimeSnapshot,
    pub(super) has_raw_audio: bool,
    pub(super) has_sent_preview: bool,
    pub(super) runtime_present: bool,
    pub(super) runtime_identity: Option<RuntimeIdentity>,
    pub(super) recorder_present: bool,
    pub(super) recorder_identity: Option<RecorderIdentity>,
    pub(super) audio_job_present: bool,
    pub(super) audio_load_identity: Option<qwen_audio::AudioLoadIdentity>,
    pub(super) speaker_present: bool,
    pub(super) speaker_identity: Option<SpeakerIdentity>,
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct QwenRetirementObservation {
    pub(super) controller: wordweave5::qwen_reading::ReadingRuntimeSnapshot,
    pub(super) has_raw_audio: bool,
    pub(super) has_sent_preview: bool,
    pub(super) runtime_present: bool,
    pub(super) runtime_identity: Option<RuntimeIdentity>,
    pub(super) explicit_discard: bool,
    pub(super) recorder_present: bool,
    pub(super) recorder_identity: Option<RecorderIdentity>,
    pub(super) audio_job_present: bool,
    pub(super) audio_load_identity: Option<qwen_audio::AudioLoadIdentity>,
    pub(super) speaker_present: bool,
    pub(super) speaker_identity: Option<SpeakerIdentity>,
}
impl QwenRetirementObservation {
    pub(super) fn has_volatile_content(&self) -> bool {
        self.controller.has_audio()
            || self.has_raw_audio
            || self.controller.has_prepared()
            || self.controller.has_result()
            || self.has_sent_preview
            || self.controller.has_settings_draft()
    }
}
impl QwenDialog {
    pub(super) fn restore_runtime_snapshot(&self) -> QwenRuntimeSnapshot {
        QwenRuntimeSnapshot {
            controller: self.controller.runtime_snapshot(),
            has_raw_audio: self.playback().is_some(),
            has_sent_preview: self.sent_preview.is_some(),
            runtime_present: self.runtime.is_some(),
            runtime_identity: self
                .runtime_identity
                .as_ref()
                .filter(|id| {
                    self.runtime
                        .as_ref()
                        .is_some_and(|runtime| id.matches(runtime))
                })
                .cloned(),
            recorder_present: self.recorder.is_some(),
            recorder_identity: self.recorder.as_ref().map(Recorder::identity),
            audio_job_present: self.audio_job.is_some(),
            audio_load_identity: self
                .audio_job
                .as_ref()
                .map(|job| job.runtime_witness().identity()),
            speaker_present: self.speaker.is_some(),
            speaker_identity: self.speaker.as_ref().and_then(Speaker::tracked_identity),
        }
    }
    fn retirement_observation(&self) -> QwenRetirementObservation {
        let snapshot = self.restore_runtime_snapshot();
        QwenRetirementObservation {
            controller: snapshot.controller,
            has_raw_audio: snapshot.has_raw_audio,
            has_sent_preview: snapshot.has_sent_preview,
            runtime_present: snapshot.runtime_present,
            runtime_identity: snapshot.runtime_identity,
            explicit_discard: false,
            recorder_present: snapshot.recorder_present,
            recorder_identity: snapshot.recorder_identity,
            audio_job_present: snapshot.audio_job_present,
            audio_load_identity: snapshot.audio_load_identity,
            speaker_present: snapshot.speaker_present,
            speaker_identity: snapshot.speaker_identity,
        }
    }
    fn bind_runtime_evidence(
        &mut self,
        evidence: std::rc::Rc<super::backup_ui::RestoreRuntimeEvidence>,
    ) {
        if let Some(previous) = self.runtime_evidence.as_ref() {
            previous.mark_lost();
            evidence.mark_lost();
            return;
        }
        let snapshot = self.restore_runtime_snapshot();
        if self.runtime_unbound_activity
            || self.runtime_retirement_observation.is_some()
            || snapshot.has_raw_audio
            || snapshot.has_sent_preview
            || snapshot.runtime_present
            || self.runtime_identity.is_some()
            || snapshot.recorder_present
            || snapshot.audio_job_present
            || snapshot.speaker_present
        {
            evidence.mark_lost();
        } else {
            evidence.register_qwen(&snapshot.controller, self.controller.runtime_witness());
        }
        self.runtime_evidence = Some(evidence);
    }
    pub(super) fn runtime_evidence_matches(
        &self,
        evidence: &std::rc::Rc<super::backup_ui::RestoreRuntimeEvidence>,
    ) -> bool {
        self.runtime_evidence
            .as_ref()
            .is_some_and(|bound| std::rc::Rc::ptr_eq(bound, evidence))
    }
    fn record_runtime_retirement(&mut self, explicit_discard: bool) {
        if self.runtime_retirement_recorded {
            return;
        }
        if self.runtime_retirement_observation.is_none() {
            let mut first = self.retirement_observation();
            first.explicit_discard = explicit_discard;
            self.runtime_retirement_observation = Some(first);
        }
        if let Some(evidence) = self.runtime_evidence.as_ref() {
            let outcome = evidence.retire_qwen(
                self.runtime_retirement_observation
                    .as_ref()
                    .expect("initial observation retained"),
            );
            self.runtime_retirement_recorded = matches!(
                outcome,
                RetirementRecordOutcome::Recorded | RetirementRecordOutcome::AlreadyRecorded
            );
        }
    }
    fn note_runtime_transition(&mut self, event: RuntimeTransition) {
        self.runtime_unbound_activity = true;
        if let Some(evidence) = self.runtime_evidence.as_ref() {
            evidence.note_qwen_transition(self.controller.runtime_snapshot().owner(), event);
        }
    }
    fn note_media_transition(&mut self, kind: MediaOwnerKind, present: bool, lost: bool) {
        self.note_runtime_transition(RuntimeTransition::MediaOwnerChanged {
            kind,
            present,
            lost,
        });
    }
    fn note_controller_change(
        &mut self,
        before: &wordweave5::qwen_reading::ReadingRuntimeSnapshot,
    ) {
        let after = self.controller.runtime_snapshot();
        // Async handle progress alone is not a host transition. Poll records
        // result adoption and handle collection separately from structural state.
        if before.generation() != after.generation()
            || before.serial() != after.serial()
            || before.phase() != after.phase()
            || before.worker_present() != after.worker_present()
            || before.reaper_count() != after.reaper_count()
            || before.has_audio() != after.has_audio()
            || before.has_prepared() != after.has_prepared()
            || before.has_result() != after.has_result()
            || before.has_settings_draft() != after.has_settings_draft()
        {
            self.note_runtime_transition(RuntimeTransition::ControllerChanged);
        }
    }
    fn poll_controller(&mut self) {
        let before = self.controller.runtime_snapshot();
        self.controller.poll();
        let after = self.controller.runtime_snapshot();
        let adopted = before.worker_present()
            && !after.worker_present()
            && before.phase() == ReadingPhase::Running
            && matches!(
                after.phase(),
                ReadingPhase::Completed | ReadingPhase::Failed
            );
        if adopted {
            self.note_runtime_transition(RuntimeTransition::ResultAdopted);
        }
        if before.reaper_count() + usize::from(adopted) > after.reaper_count() {
            self.note_runtime_transition(RuntimeTransition::LocalTaskCollected);
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeReleaseFault {
    Spawn,
    Handoff,
    Panic,
}

pub(super) struct QwenDialog {
    runtime_evidence: Option<std::rc::Rc<super::backup_ui::RestoreRuntimeEvidence>>,
    runtime_retirement_recorded: bool,
    runtime_unbound_activity: bool,
    host_playback_scope_mismatch: bool,
    #[cfg(test)]
    synthetic_speaker_only: bool,
    runtime_retirement_observation: Option<QwenRetirementObservation>,
    pub(super) controller: ReadingController,
    pub(super) raw_audio: Option<Vec<u8>>,
    #[cfg(not(feature = "early-trial"))]
    selection: Option<Selection>,
    transport_error: Option<SafeError>,
    local_busy: bool,
    pub(super) notice: Option<String>,
    target_id: String,
    target_version: Vec<u8>,
    reference: String,
    recorder: Option<Recorder>,
    recording_started: Option<Instant>,
    speaker: Option<Speaker>,
    #[cfg(test)]
    speaker_factory: Option<Box<dyn FnOnce(SpeakerAttempt, &[u8], f64) -> Result<Speaker, String>>>,
    runtime: Option<tokio::runtime::Runtime>,
    runtime_identity: Option<RuntimeIdentity>,
    #[cfg(test)]
    release_fault: Option<RuntimeReleaseFault>,
    pub(super) settings_requested: bool,
    credential_present: bool,
    audio_job: Option<AudioLoadJob>,
    audio_label: String,
    // Display-only receipt. Never used to authorize a send after the prepared snapshot expires.
    sent_preview: Option<PreparedPreview>,
    #[cfg(debug_assertions)]
    preview_tail: bool,
}
pub(super) fn recording_stop_due(elapsed: Duration, device_failed: bool) -> bool {
    elapsed >= Duration::from_secs(30) || device_failed
}
pub(super) fn original_audio_playing(snapshot: Option<&crate::media::PlaybackSnapshot>) -> bool {
    snapshot.is_some_and(|state| state.playing && !state.loading)
}

#[cfg(test)]
struct WatchedTransport {
    lease: crate::ai::trial_egress::Lease,
    // Keep the original transport alive, but never dispatch to it from this wrapper.
    _inner: Arc<dyn Transport>,
}

#[cfg(test)]
impl Transport for WatchedTransport {
    fn send<'a>(&'a self, _: qwen_audio::ProviderRequest) -> qwen_audio::TransportFuture<'a> {
        let lease = self.lease.clone();
        let _block = lease.reject(crate::ai::trial_egress::Entry::QwenSend);
        Box::pin(async move {
            // The future retains the old registration even after its Watch is dropped.
            let _lease = lease;
            Err(qwen_audio::TransportFailure::Network)
        })
    }
}

impl QwenDialog {
    pub(super) fn new(
        entry: &Entry,
        store: Arc<dyn CredentialStore>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, SafeError> {
        Self::with_transport(entry, store, Ok(transport))
    }
    fn with_transport(
        entry: &Entry,
        store: Arc<dyn CredentialStore>,
        transport: Result<Arc<dyn Transport>, SafeError>,
    ) -> Result<Self, SafeError> {
        let (transport, transport_error) = match transport {
            Ok(client) => (Some(client), None),
            #[cfg(feature = "early-trial")]
            Err(error) => return Err(error),
            #[cfg(not(feature = "early-trial"))]
            Err(error) => (None, Some(error)),
        };
        #[cfg(test)]
        let transport: Option<Arc<dyn Transport>> = match crate::ai::trial_egress::capture()
            .map_err(|_| SafeError::new(ErrorCode::InvalidState, SendDisposition::NotSent))?
        {
            Some(lease) => transport.map(|transport| {
                Arc::new(WatchedTransport {
                    lease,
                    _inner: transport,
                }) as Arc<dyn Transport>
            }),
            None => transport,
        };
        let reference = entry.completed();
        let version = serde_json::to_vec(entry)
            .map_err(|_| SafeError::new(ErrorCode::InvalidState, SendDisposition::NotSent))?;
        let target = ReadingTarget::new(entry.id.clone(), version.clone(), reference.clone())?;
        let mut controller = ReadingController::with_transport(target, store, transport)?;
        let settings = controller.begin_settings()?;
        controller.cancel_settings();
        Ok(Self {
            runtime_evidence: None,
            runtime_retirement_recorded: false,
            runtime_unbound_activity: false,
            host_playback_scope_mismatch: false,
            #[cfg(test)]
            synthetic_speaker_only: false,
            runtime_retirement_observation: None,
            controller,
            raw_audio: None,
            #[cfg(not(feature = "early-trial"))]
            selection: None,
            transport_error,
            local_busy: false,
            notice: None,
            target_id: entry.id.clone(),
            target_version: version,
            reference,
            recorder: None,
            recording_started: None,
            speaker: None,
            #[cfg(test)]
            speaker_factory: None,
            runtime: None,
            runtime_identity: None,
            #[cfg(test)]
            release_fault: None,
            settings_requested: false,
            credential_present: settings.credential_present,
            audio_job: None,
            audio_label: String::new(),
            sent_preview: None,
            #[cfg(debug_assertions)]
            preview_tail: false,
        })
    }
    pub(super) fn playback(&self) -> Option<&[u8]> {
        #[cfg(not(feature = "early-trial"))]
        if let Some(selected) = &self.selection {
            return Some(selected.audio.playback_wav());
        }
        self.raw_audio.as_deref()
    }
    fn clear_playback(&mut self) {
        #[cfg(not(feature = "early-trial"))]
        {
            self.selection = None;
        }
        self.raw_audio = None;
    }
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn local_selection(&self) -> Option<&Selection> {
        let selected = self.selection.as_ref()?;
        let current = self.controller.runtime_snapshot();
        (selected.key == (current.owner(), current.generation())
            && self.controller.selected_audio().is_some()
            && !self.audio_loading()
            && self.recorder.is_none())
        .then_some(selected)
    }
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn local_ready(&self) -> bool {
        self.speaker.is_none() && self.recorder.is_none() && !self.audio_loading()
    }
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn history_playback_input_busy(&self) -> bool {
        self.recorder.is_some() || self.audio_loading()
    }
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn history_retained_audio(&self) -> Option<&qwen_audio::AudioInput> {
        self.selection.as_ref().map(|selection| &selection.audio)
    }
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn target_version(&self) -> &[u8] {
        &self.target_version
    }
    #[cfg(not(feature = "early-trial"))]
    fn remember_selection(&mut self, recorded: bool, partial: bool) {
        let current = self.controller.runtime_snapshot();
        self.selection = self.controller.selected_audio().map(|audio| Selection {
            key: (current.owner(), current.generation()),
            audio,
            recorded,
            partial,
            reference: self.reference.clone(),
            entry: self.target_id.clone(),
        });
    }
    pub(super) fn check_target(&mut self, entry: Option<&Entry>) {
        let same = entry.is_some_and(|e| {
            e.id == self.target_id
                && e.completed() == self.reference
                && serde_json::to_vec(e).is_ok_and(|v| v == self.target_version)
        });
        if !same
            && !matches!(
                self.controller.view().phase,
                ReadingPhase::Invalidated | ReadingPhase::Closed
            )
        {
            self.record_runtime_retirement(false);
            self.controller.invalidate_target();
            self.stop_media();
            self.clear_playback();
            self.sent_preview = None;
            self.notice = Some("対象の教材が変更されました。閉じて教材から開き直してください。以前の対象では送信しません。".into());
        }
    }
    pub(super) fn accept_recording(&mut self, captured: CapturedRecording) {
        self.clear_playback();
        self.audio_label = "練習の録音.wav".into();
        let warning = captured.warning.is_some();
        match self
            .controller
            .set_audio("練習の録音.wav".into(), captured.wav.clone())
        {
            Ok(()) => {
                #[cfg(not(feature = "early-trial"))]
                self.remember_selection(true, warning);
                #[cfg(not(feature = "early-trial"))]
                let message = super::history_jobs::ui::PARTIAL;
                #[cfg(feature = "early-trial")]
                let message = "録音機器の問題で途中までの音声を保存しました。この画面で原音を確認してください。";
                self.notice = warning.then(|| message.to_owned());
            }
            Err(e) => self.notice = Some(user_error(&e).into()),
        }
        self.raw_audio = Some(captured.wav);
        self.note_runtime_transition(RuntimeTransition::ControllerChanged);
    }
    pub(super) fn audio_loading(&self) -> bool {
        self.audio_job.is_some()
    }
    pub(super) fn select_audio(&mut self, path: Option<PathBuf>) {
        let Some(path) = path else {
            return;
        };
        if self.recorder.is_some() || self.local_busy {
            return;
        }
        let before = self.controller.runtime_snapshot();
        let cleared = self.controller.clear_audio();
        self.note_controller_change(&before);
        if let Err(e) = cleared {
            self.notice = Some(user_error(&e).into());
            return;
        }
        self.clear_playback();
        self.discard_audio_job();
        if !self.stop_playback() {
            return;
        }
        self.audio_label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "選択した音声".into());
        match AudioLoadJob::start(path) {
            Ok(job) => {
                if let Some(evidence) = &self.runtime_evidence {
                    let c = self.controller.runtime_snapshot();
                    evidence.register_audio_load(c.owner(), c.generation(), job.runtime_witness());
                } else {
                    self.runtime_unbound_activity = true;
                }
                self.audio_job = Some(job);
                self.notice = None;
            }
            Err(e) => {
                // start only returns Err before a worker has been spawned.
                if let Some(evidence) = &self.runtime_evidence {
                    evidence.note_audio_start_failed(self.controller.runtime_snapshot().owner());
                } else {
                    self.runtime_unbound_activity = true;
                }
                self.notice = Some(user_error(&e).into());
            }
        }
    }
    fn poll_audio(&mut self) {
        let Some(result) = self.audio_job.as_mut().and_then(|job| job.try_take()) else {
            return;
        };
        let identity = self
            .audio_job
            .as_ref()
            .expect("received job")
            .runtime_witness()
            .identity();
        self.note_audio_disposition(&identity, AudioLoadDisposition::Handling);
        self.audio_job = None;
        if !matches!(
            self.controller.view().phase,
            ReadingPhase::Input | ReadingPhase::Confirming
        ) {
            self.note_audio_disposition(&identity, AudioLoadDisposition::Discarded);
            return;
        }
        let before = self.controller.runtime_snapshot();
        let mut disposition = AudioLoadDisposition::Discarded;
        match result {
            Ok(audio) => {
                let playback = (cfg!(feature = "early-trial") || audio.wire_format() == "wav")
                    .then(|| audio.playback_wav().to_vec());
                match self
                    .controller
                    .set_validated_audio(self.audio_label.clone(), audio)
                {
                    Ok(()) => {
                        self.raw_audio = playback;
                        #[cfg(not(feature = "early-trial"))]
                        self.remember_selection(false, false);
                        self.notice = None;
                        disposition = AudioLoadDisposition::Adopted;
                    }
                    Err(e) => self.notice = Some(user_error(&e).into()),
                }
            }
            Err(e) => self.notice = Some(user_error(&e).into()),
        }
        self.note_controller_change(&before);
        self.note_audio_disposition(&identity, disposition);
    }
    fn note_audio_disposition(
        &mut self,
        id: &qwen_audio::AudioLoadIdentity,
        disposition: AudioLoadDisposition,
    ) {
        if let Some(evidence) = &self.runtime_evidence {
            evidence.note_audio_load(self.controller.runtime_snapshot().owner(), id, disposition);
        } else {
            self.runtime_unbound_activity = true;
        }
    }
    fn discard_audio_job(&mut self) {
        let id = self
            .audio_job
            .as_ref()
            .map(|job| job.runtime_witness().identity());
        self.audio_job = None;
        if let Some(id) = id {
            self.note_audio_disposition(&id, AudioLoadDisposition::Discarded);
        }
    }
    fn retire_playback(&mut self, id: &SpeakerIdentity) {
        self.runtime_unbound_activity = true;
        if let Some(evidence) = &self.runtime_evidence {
            evidence.retire_speaker(self.controller.runtime_snapshot().owner(), id);
        }
    }
    pub(super) fn stop_playback(&mut self) -> bool {
        if let Some(speaker) = self.speaker.take() {
            let id = speaker.tracked_identity();
            let stopped = speaker.stop_and_release();
            if let Some(id) = id {
                self.retire_playback(&id);
            } else {
                self.note_media_transition(MediaOwnerKind::Speaker, false, true);
                if let Some(evidence) = &self.runtime_evidence {
                    evidence.mark_lost();
                }
            }
            if stopped.is_err() {
                self.notice =
                    Some("原音の再生を停止できません。音声機能を確認してください。".into());
                return false;
            }
        }
        true
    }
    fn note_recording(&mut self, id: &RecorderIdentity, next: RecorderDisposition) {
        self.runtime_unbound_activity = true;
        if let Some(evidence) = &self.runtime_evidence {
            evidence.note_recorder(self.controller.runtime_snapshot().owner(), id, next);
        }
    }
    fn take_recording(&mut self) -> Option<(RecorderIdentity, Recorder)> {
        let recorder = self.recorder.take()?;
        let id = recorder.identity();
        self.note_recording(&id, RecorderDisposition::Handling);
        Some((id, recorder))
    }
    fn cancel_recording(&mut self) {
        if let Some((id, recorder)) = self.take_recording() {
            recorder.cancel();
            self.note_recording(&id, RecorderDisposition::Discarded);
        }
        self.recording_started = None;
    }
    fn stop_media(&mut self) {
        self.discard_audio_job();
        self.cancel_recording();
        self.stop_playback();
    }
    pub(super) fn close(&mut self) {
        self.close_with_disposition(false);
    }
    fn close_with_disposition(&mut self, explicit_discard: bool) {
        self.record_runtime_retirement(explicit_discard);
        self.controller.close();
        self.stop_media();
        self.clear_playback();
        self.sent_preview = None;
        if let Some(runtime) = self.runtime.take() {
            self.release_runtime(runtime);
        }
    }
    fn release_runtime(&mut self, runtime: tokio::runtime::Runtime) {
        let owner = self.controller.runtime_snapshot().owner();
        let Some(evidence) = &self.runtime_evidence else {
            runtime.shutdown_background();
            return;
        };
        let Some(id) = self.runtime_identity.take().filter(|id| {
            id.matches(&runtime)
                && self.runtime_retirement_recorded
                && self
                    .runtime_retirement_observation
                    .as_ref()
                    .is_some_and(|first| {
                        first.controller.owner() == owner
                            && first.runtime_identity.as_ref() == Some(id)
                    })
        }) else {
            evidence.runtime_release_failed(owner);
            runtime.shutdown_background();
            return;
        };

        // Never capture the runtime in a spawn closure: a failed spawn drops its captures here.
        let (send, receive) = std::sync::mpsc::sync_channel::<tokio::runtime::Runtime>(1);
        #[cfg(test)]
        let fault = self.release_fault.take();
        let spawn = || {
            std::thread::Builder::new()
                .name("qwen-runtime-release".into())
                .spawn(move || {
                    let runtime = receive.recv().expect("runtime handoff");
                    drop(runtime);
                    #[cfg(test)]
                    if fault == Some(RuntimeReleaseFault::Panic) {
                        panic!("synthetic release failure");
                    }
                })
        };
        #[cfg(test)]
        let spawn = || {
            if fault == Some(RuntimeReleaseFault::Spawn) {
                return Err(std::io::Error::other("synthetic spawn failure"));
            }
            if fault == Some(RuntimeReleaseFault::Handoff) {
                drop(spawn);
                return std::thread::Builder::new().spawn(|| {});
            }
            spawn()
        };
        let Ok(handle) = spawn() else {
            evidence.runtime_release_failed(owner);
            runtime.shutdown_background();
            return;
        };
        match send.send(runtime) {
            Ok(()) => evidence.retire_runtime(owner, &id, handle),
            Err(error) => {
                evidence.runtime_release_failed(owner);
                error.0.shutdown_background();
            }
        }
    }
    #[cfg(test)]
    pub(super) fn finish_egress_test(&mut self) {
        let runtime = self.runtime.take();
        self.close();
        // Synchronous destruction waits for worker shutdown while the test still owns Watch.
        drop(runtime);
    }
    fn start_recording_with(
        &mut self,
        start: impl FnOnce(RecorderAttempt) -> Result<Recorder, String>,
    ) {
        if self.local_busy || self.audio_loading() || !self.stop_playback() {
            return;
        }
        let before = self.controller.runtime_snapshot();
        let cleared = self.controller.clear_audio();
        self.note_controller_change(&before);
        if let Err(e) = cleared {
            self.notice = Some(user_error(&e).into());
            return;
        }
        self.clear_playback();
        let attempt = RecorderAttempt::new();
        let witness = attempt.witness();
        let id = witness.identity();
        self.runtime_unbound_activity = true;
        if let Some(evidence) = &self.runtime_evidence {
            let c = self.controller.runtime_snapshot();
            evidence.register_recorder(c.owner(), c.generation(), witness.clone());
        }
        match start(attempt) {
            Ok(r) => {
                let matched =
                    r.identity() == id && witness.snapshot().outcome == RecorderOutcome::Open;
                if !matched {
                    if let Some(evidence) = &self.runtime_evidence {
                        evidence.mark_lost();
                    }
                }
                if let Some((old_id, old)) = self.take_recording() {
                    drop(old);
                    self.note_recording(&old_id, RecorderDisposition::Discarded);
                }
                self.recorder = Some(r);
                if matched {
                    self.note_recording(&id, RecorderDisposition::Active);
                }
                self.recording_started = Some(Instant::now());
                self.notice = None;
            }
            Err(_) => {
                self.note_recording(&id, RecorderDisposition::Discarded);
                self.notice = Some(
                    "録音を開始できません。Windowsのマイク許可と入力デバイスを確認してください。"
                        .into(),
                );
            }
        }
    }
    fn finish_recording(&mut self) {
        self.recording_started = None;
        if let Some((id, recorder)) = self.take_recording() {
            match recorder.finish_with_warning() {
                Ok(captured) => {
                    self.accept_recording(captured);
                    self.note_recording(&id, RecorderDisposition::Adopted);
                }
                Err(_) => {
                    self.clear_playback();
                    let before = self.controller.runtime_snapshot();
                    let _ = self.controller.clear_audio();
                    self.note_controller_change(&before);
                    self.notice = Some(
                        "録音を取得できません。マイクと入力デバイスを確認してください。".into(),
                    );
                    self.note_recording(&id, RecorderDisposition::Discarded);
                }
            }
        }
    }
    pub(super) fn dispatch_frame(&mut self, actions: &[QwenAction], ctx: &egui::Context) -> bool {
        // Cancellation wins even if a send or ready completion occurs in this same frame.
        if actions
            .iter()
            .any(|a| matches!(a, QwenAction::ViewportClose))
        {
            self.close();
            return true;
        }
        if actions.iter().any(|a| matches!(a, QwenAction::Close)) {
            self.close_with_disposition(true);
            return true;
        }
        if actions.iter().any(|a| matches!(a, QwenAction::Cancel)) {
            let before = self.controller.runtime_snapshot();
            self.controller.cancel();
            self.note_controller_change(&before);
            self.stop_media();
            self.poll_controller();
            return false;
        }
        for action in actions {
            let result = match action {
                #[cfg(not(feature = "early-trial"))]
                QwenAction::Send(_) => {
                    self.notice = Some(
                        "送信するには原音と英文を保存し、音声履歴で今回の内容を確認してください。"
                            .into(),
                    );
                    continue;
                }
                #[cfg(feature = "early-trial")]
                QwenAction::Send(id) => {
                    if self.local_busy
                        || self.transport_error.is_some()
                        || self.recorder.is_some()
                        || self.audio_loading()
                        || !self.stop_playback()
                    {
                        continue;
                    }
                    if self.runtime.is_none() {
                        match tokio::runtime::Builder::new_multi_thread()
                            .worker_threads(2)
                            .enable_all()
                            .build()
                        {
                            Ok(runtime) => {
                                let id = RuntimeIdentity::for_runtime(&runtime);
                                self.runtime_identity = Some(id.clone());
                                self.runtime = Some(runtime);
                                self.note_runtime_transition(RuntimeTransition::RuntimeStarted(id));
                            }
                            Err(_) => {
                                self.notice = Some("評価処理を開始できません。閉じて開き直してください。送信していません。".into());
                                continue;
                            }
                        }
                    }
                    let preview = self.controller.view().preview;
                    self.controller
                        .human_send(*id, self.runtime.as_ref().unwrap().handle())
                        .map(|()| {
                            self.sent_preview = preview;
                            self.notice = None;
                            self.note_runtime_transition(RuntimeTransition::SendStarted);
                        })
                }
                QwenAction::Restart => {
                    let before = self.controller.runtime_snapshot();
                    let result = self.controller.restart().map(|()| {
                        #[cfg(not(feature = "early-trial"))]
                        if let Some(selected) = &mut self.selection {
                            if self.controller.selected_audio().is_some_and(|audio| {
                                std::ptr::eq(audio.bytes(), selected.audio.bytes())
                            }) {
                                selected.key.1 = self.controller.runtime_snapshot().generation();
                            }
                        }
                        self.sent_preview = None;
                        self.notice = None;
                    });
                    self.note_controller_change(&before);
                    result
                }
                QwenAction::GoToSettings => {
                    let view = self.controller.view();
                    if (!self.credential_present
                        || view.error.as_ref().is_some_and(connection_error))
                        && self.recorder.is_none()
                        && !self.audio_loading()
                        && matches!(
                            view.phase,
                            ReadingPhase::Input
                                | ReadingPhase::Confirming
                                | ReadingPhase::Failed
                                | ReadingPhase::Cancelled
                        )
                    {
                        self.settings_requested = true;
                        self.close_with_disposition(true);
                        return true;
                    }
                    Ok(())
                }
                QwenAction::StartRecording => {
                    self.start_recording_with(RecorderAttempt::start);
                    Ok(())
                }
                QwenAction::FinishRecording => {
                    self.finish_recording();
                    Ok(())
                }
                QwenAction::CancelRecording => {
                    self.cancel_recording();
                    self.clear_playback();
                    let before = self.controller.runtime_snapshot();
                    let result = self.controller.clear_audio();
                    self.note_controller_change(&before);
                    result
                }
                QwenAction::ChooseAudio => {
                    let path = rfd::FileDialog::new()
                        .set_title("例文を読んだ音声を選択")
                        .add_filter("音声ファイル", &["wav", "mp3", "aac", "amr", "3gp", "3gpp"])
                        .pick_file();
                    self.select_audio(path);
                    Ok(())
                }
                QwenAction::Play => {
                    if self.local_busy || self.audio_loading() {
                        continue;
                    }
                    let c = self.controller.runtime_snapshot();
                    let permitted = self
                        .runtime_evidence
                        .as_ref()
                        .filter(|_| !self.host_playback_scope_mismatch)
                        .ok_or_else(|| "音声出力の管理状態を確認できません。".to_owned())
                        .and_then(|e| e.check_qwen_playback_start(c.owner(), c.generation()));
                    if let Err(error) = permitted {
                        self.notice = Some(error);
                        continue;
                    }
                    if self.playback().is_some() && self.stop_playback() {
                        let attempt = SpeakerAttempt::new();
                        let id = attempt.identity();
                        self.runtime_unbound_activity = true;
                        if !self.runtime_evidence.as_ref().is_some_and(|e| {
                            e.try_register_speaker(c.owner(), c.generation(), attempt.witness())
                        }) {
                            self.notice = Some("音声出力の登録を確認できません。".into());
                            continue;
                        }
                        #[cfg(test)]
                        let factory = self.speaker_factory.take();
                        #[cfg(test)]
                        {
                            self.synthetic_speaker_only |= factory.is_some();
                        }
                        let raw = self.playback().expect("audio checked above");
                        #[cfg(test)]
                        let result = match factory {
                            Some(factory) => factory(attempt, raw, 1.0),
                            None => {
                                assert!(
                                    !self.synthetic_speaker_only,
                                    "unexpected Qwen WAV backend creation without a fixture"
                                );
                                attempt.play_wav(raw, 1.0)
                            }
                        };
                        #[cfg(not(test))]
                        let result = attempt.play_wav(raw, 1.0);
                        if let Ok(speaker) = result {
                            let matched = speaker.tracked_identity().as_ref() == Some(&id);
                            self.speaker = Some(speaker);
                            if matched {
                                self.note_runtime_transition(RuntimeTransition::SpeakerStarted(id));
                            } else if let Some(evidence) = &self.runtime_evidence {
                                evidence.mark_lost();
                            }
                        } else {
                            self.notice = Some(
                                "原音を再生できません。音声形式と出力デバイスを確認してください。"
                                    .into(),
                            );
                            self.retire_playback(&id);
                        }
                    }
                    Ok(())
                }
                QwenAction::StopPlayback => {
                    self.stop_playback();
                    Ok(())
                }
                QwenAction::Cancel | QwenAction::Close | QwenAction::ViewportClose => {
                    unreachable!()
                }
            };
            if let Err(e) = result {
                self.notice = Some(user_error(&e).into());
            }
        }
        self.poll_audio();
        self.poll_controller();
        ctx.request_repaint_after(Duration::from_millis(100));
        false
    }
    #[cfg(test)]
    pub(super) fn sent_preview_for_test(&self) -> Option<&PreparedPreview> {
        self.sent_preview.as_ref()
    }
    fn preparation_ui(
        &mut self,
        ui: &mut egui::Ui,
        view: &ReadingView,
        actions: &mut Vec<QwenAction>,
        playing: bool,
    ) {
        let recording = self.recorder.is_some();
        let loading = self.audio_loading();
        let editable = matches!(view.phase, ReadingPhase::Input | ReadingPhase::Confirming);
        ui.strong("読む例文（この教材の主な例文）");
        ui.add(egui::Label::new(&self.reference).wrap().selectable(true));
        if editable {
            body_text(ui, "例文を録音するか、対応する音声を選んでください。音声の検査が完了するまで送信できません。");
        }
        if let Some(r) = self.recorder.as_ref() {
            ui.strong(format!(
                "録音中：{:.1}秒 / 最大30秒",
                r.elapsed().as_secs_f64()
            ));
            body_text(ui, "例文を読み、「録音を終了」で原音を確認してください。この録音だけを捨てる場合は「この録音を破棄」を選んでください。");
        }
        ui.horizontal_wrapped(|ui| {
            if editable
                && control(
                    ui,
                    if recording {
                        "録音を終了"
                    } else {
                        "録音を開始（最大30秒）"
                    },
                    "qwen-record",
                    !loading && !self.local_busy,
                )
            {
                actions.push(if recording {
                    QwenAction::FinishRecording
                } else {
                    QwenAction::StartRecording
                });
            }
            if recording {
                if control(ui, "この録音を破棄", "qwen-discard-recording", true) {
                    actions.push(QwenAction::CancelRecording);
                }
            } else {
                if editable
                    && control(
                        ui,
                        "音声を選ぶ",
                        "qwen-select-wav",
                        !loading && !self.local_busy,
                    )
                {
                    actions.push(QwenAction::ChooseAudio);
                }
                if control(
                    ui,
                    "原音を聞く",
                    "qwen-play",
                    self.playback().is_some() && !loading && !self.local_busy,
                ) {
                    actions.push(QwenAction::Play);
                }
            }
            if super::playback_panel::stop_button(ui, "qwen-stop", playing) {
                actions.push(QwenAction::StopPlayback);
            }
        });
        if let Some(info) = &view.audio_info {
            ui.strong(format!(
                "音声：{} / {:.1}秒",
                self.audio_label, info.duration_seconds
            ));
        }
        if loading {
            ui.spinner();
            ui.strong("音声を確認中");
            body_text(ui, "音声の形式と長さを確認しています。中止する場合は「取消し」または「閉じる」を選んでください。");
            if control(ui, "取消し", "qwen-cancel", true) {
                actions.push(QwenAction::Cancel);
            }
        }
        let details = ui.ww_collapsing("対応形式・音声の詳細", |ui| {
            body_text(ui, "WAV（PCM16）・MP3・AAC（ADTS）・AMR・3GP・3GPP（音声のみ）。1・2チャンネル / 8〜48kHz / 60秒以下 / 6MiB以下。録音は最大30秒です。");
            if let Some(info) = &view.audio_info {
                ui.label(format!("選択済み：{} / {}Hz / {}ch / {} bytes", view.audio_format.unwrap_or("").to_ascii_uppercase(), info.sample_rate, info.channels, info.byte_len));
            }
        });
        record_rect(ui.ctx(), "qwen-audio-details", details.header_response.rect);
        if editable {
            if let Some(error) = view.error.as_ref().filter(|e| !connection_error(e)) {
                render_error(
                    ui,
                    error,
                    view.phase,
                    self.playback().is_some() && !recording && !loading,
                );
            }
            if let Some(notice) = &self.notice {
                #[cfg(not(feature = "early-trial"))]
                if notice == super::history_jobs::ui::PARTIAL {
                    ui.add(egui::Label::new(notice).wrap());
                    return;
                }
                body_text(ui, notice);
            }
        }
    }
    fn confirmation_ui(
        &mut self,
        ui: &mut egui::Ui,
        view: &ReadingView,
        actions: &mut Vec<QwenAction>,
    ) {
        let editable = matches!(view.phase, ReadingPhase::Input | ReadingPhase::Confirming);
        if let Some(error) = &self.transport_error {
            ui.label("通信を初期化できないため、Qwenへの送信を停止しています。ローカル保存・解析は利用できます。");
            body_text(ui, user_error(error));
            return;
        }
        if !self.credential_present || view.error.as_ref().is_some_and(connection_error) {
            ui.strong("接続が未設定、または接続設定の確認が必要です");
            body_text(ui, "「設定 → AI接続」のQwen欄で設定を確認してください。移動すると、この画面の音声と結果を破棄します。");
            if let Some(error) = view.error.as_ref().filter(|e| connection_error(e)) {
                render_error(ui, error, view.phase, false);
            }
            if self.recorder.is_none()
                && !self.audio_loading()
                && matches!(
                    view.phase,
                    ReadingPhase::Input
                        | ReadingPhase::Confirming
                        | ReadingPhase::Failed
                        | ReadingPhase::Cancelled
                )
                && control(ui, "設定のAI接続を開く", "qwen-settings", true)
            {
                actions.push(QwenAction::GoToSettings);
            }
        }
        let preview = if editable {
            view.preview.as_ref()
        } else {
            self.sent_preview.as_ref()
        };
        if let Some(p) = preview {
            ui.strong(if editable {
                "送信前の確認"
            } else {
                "送信時に確認した内容（閲覧用）"
            });
            ui.strong(format!(
                "音声：{} / {:.1}秒",
                p.audio_label, p.audio_info.duration_seconds
            ));
            ui.add(
                egui::Label::new(format!("送信する英文：{}", p.reference))
                    .wrap()
                    .selectable(true),
            );
            ui.ww_collapsing("送信音声の詳細", |ui| {
                ui.label(format!(
                    "音声の詳細：{} / {}Hz / {}ch / {} bytes",
                    p.audio_format.to_ascii_uppercase(),
                    p.audio_info.sample_rate,
                    p.audio_info.channels,
                    p.audio_info.byte_len
                ));
            });
            if editable {
                #[cfg(not(feature = "early-trial"))]
                body_text(
                    ui,
                    "保存後、音声履歴の詳細で今回の送信内容を確認してください。",
                );
                #[cfg(feature = "early-trial")]
                {
                    body_text(ui, "音声と英文を確認し、送信ボタンを押してください。確認しただけでは送信しません。");
                    if control(
                        ui,
                        "確認した内容を送信して評価",
                        "qwen-send",
                        self.recorder.is_none() && !self.audio_loading() && !self.local_busy,
                    ) {
                        actions.push(QwenAction::Send(p.id));
                    }
                }
            }
        } else if editable {
            body_text(ui, "①で音声を準備してください。検査済みの音声と有効な接続設定が揃うと、ここに送信内容を表示します。");
        } else {
            ui.label("送信時の確認内容はありません。");
        }
    }
    fn evaluation_ui(
        &mut self,
        ui: &mut egui::Ui,
        view: &ReadingView,
        actions: &mut Vec<QwenAction>,
    ) {
        match view.phase {
            ReadingPhase::Input | ReadingPhase::Confirming => {
                ui.label("②で送信すると、ここに評価結果を表示します。");
            }
            ReadingPhase::Running => {
                ui.spinner();
                ui.strong("音声を評価中");
                body_text(ui, "最大180秒待機します。自動再送はしません。中止する場合は「取消し」または「閉じる」を選んでください。");
                if control(ui, "取消し", "qwen-cancel", true) {
                    actions.push(QwenAction::Cancel);
                }
            }
            ReadingPhase::Completed => {
                if let Some(result) = &view.result {
                    render_result(ui, result, &self.reference);
                }
            }
            ReadingPhase::Failed => {
                ui.strong("評価を完了できませんでした");
            }
            ReadingPhase::Cancelled => {
                ui.strong("処理を取り消しました");
                body_text(ui, "「もう一度練習」から音声と例文を確認し直してください。");
            }
            ReadingPhase::Invalidated => {
                ui.strong("対象の教材が変更されました");
                body_text(
                    ui,
                    "閉じて教材から開き直してください。以前の対象では送信しません。",
                );
            }
            ReadingPhase::Closed => {}
        }
        if matches!(
            view.phase,
            ReadingPhase::Cancelled | ReadingPhase::Failed | ReadingPhase::Invalidated
        ) {
            let text = if view.disposition == SendDisposition::NotSent {
                "送信していません。"
            } else {
                "送信済みの可能性があります。遠隔処理の完了と課金は不明です。自動再送はしません。"
            };
            body_text(ui, text);
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::new("qwen-disposition-text"), text.to_owned())
            });
        }
        if !matches!(view.phase, ReadingPhase::Input | ReadingPhase::Confirming) {
            if let Some(error) = &view.error {
                render_error(ui, error, view.phase, self.playback().is_some());
            }
            if let Some(notice) = &self.notice {
                body_text(ui, notice);
            }
        }
        if matches!(
            view.phase,
            ReadingPhase::Cancelled | ReadingPhase::Failed | ReadingPhase::Completed
        ) && control(ui, "もう一度練習", "qwen-restart", true)
        {
            actions.push(QwenAction::Restart);
        }
    }
    pub(super) fn poll_recording_limit(&mut self) {
        if self.recorder.as_ref().is_some_and(|r| {
            let elapsed = r.elapsed().max(
                self.recording_started
                    .map(|t| t.elapsed())
                    .unwrap_or_default(),
            );
            recording_stop_due(elapsed, r.error().is_some())
        }) {
            self.finish_recording();
        }
    }

    pub(super) fn render(&mut self, ctx: &egui::Context) -> bool {
        self.render_with_history(ctx, false, false, |_, _| {})
    }
    fn render_with_history(
        &mut self,
        ctx: &egui::Context,
        local: bool,
        confirming: bool,
        mut history: impl FnMut(&mut egui::Ui, &QwenDialog),
    ) -> bool {
        #[cfg(test)]
        ctx.data_mut(|data| data.remove::<String>(egui::Id::new("qwen-disposition-text")));
        self.poll_recording_limit();
        let mut playing = false;
        if let Some(speaker) = self.speaker.as_mut() {
            match speaker.snapshot() {
                Ok(snapshot) => {
                    playing = original_audio_playing(Some(&snapshot));
                    if local
                        && !playing
                        && !snapshot.loading
                        && snapshot.duration_seconds > 0.
                        && snapshot.position_seconds >= snapshot.duration_seconds
                    {
                        self.stop_playback();
                    }
                }
                Err(_) => {
                    self.stop_playback();
                    self.notice = Some(
                        "原音の再生中に問題が発生しました。出力デバイスを確認してください。".into(),
                    );
                }
            }
        }
        // Preparing a local confirmation is not consent to send. Keep its ID stable on redraw.
        let view = self.controller.view();
        if view.phase == ReadingPhase::Input
            && !local
            && self.transport_error.is_none()
            && view.audio_info.is_some()
            && view.error.is_none()
            && self.credential_present
            && self.recorder.is_none()
            && !self.audio_loading()
        {
            let before = self.controller.runtime_snapshot();
            if let Err(error) = self.controller.prepare() {
                self.notice = Some(user_error(&error).into());
            }
            self.note_controller_change(&before);
        }
        let mut actions = Vec::new();
        let screen = ctx.screen_rect();
        let response = egui::Modal::new(egui::Id::new("qwen-reading"))
            .show(ctx, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                // eframe can replace Context's initial style after creation. Set dialog typography locally.
                for (kind, size) in [(egui::TextStyle::Body, 19.0), (egui::TextStyle::Small, 16.0),
                    (egui::TextStyle::Button, 18.0), (egui::TextStyle::Heading, 24.0)] {
                    if let Some(font) = ui.style_mut().text_styles.get_mut(&kind) { font.size = size; }
                }
                ui.set_width((screen.width() - 48.0).clamp(120.0, 760.0));
                // Area retains its previous/default height. Let the scroll body use the
                // current viewport, rather than keeping an unnecessary ~600px cap.
                ui.set_max_height((screen.height() - 48.0).max(0.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                let content_top = ui.cursor().top();
                let compact = local && (screen.height() < 680.0 || screen.width() < 520.0);
                if !compact {
                    ui.heading("例文を読んで発音を確認");
                    if !local { ui.label("① 音声の準備 → ② 送信内容の確認 → ③ 評価結果"); }
                }
                let view = self.controller.view();
                let editable = matches!(view.phase, ReadingPhase::Input | ReadingPhase::Confirming);
                ui.strong(if confirming {
                    "送信する音声と英文"
                } else if local && editable {
                    "音声の準備・保存・解析"
                } else if editable {
                    if self.recorder.is_some() || self.audio_loading() || view.audio_info.is_none() {
                        "現在：① 音声を準備する"
                    } else { "現在：② 送信内容を確認する" }
                } else { "現在：③ 評価結果を確認する" });
                // Use the actual wrapped footer text metrics at this width and font size.
                // The footer remains outside the scroll area even at enlarged/narrow sizes.
                let footer_note = if confirming {
                    "閉じると送信確認を取り消します。保存済みの履歴は残ります。"
                } else if local {
                    "閉じると画面の音声と評価を破棄します。音声履歴の処理と保存済みの記録は残ります。"
                } else {
                    "この画面を閉じると録音と結果を破棄します。\n教材・学習記録・チャットには保存しません。"
                };
                let footer_text_height = ui.fonts(|fonts| fonts.layout(
                    footer_note.into(), egui::TextStyle::Body.resolve(ui.style()),
                    ui.visuals().text_color(), ui.available_width(),
                ).size().y);
                let footer_height = 40.0 + footer_text_height + 3.0 * ui.spacing().item_spacing.y + 6.0;
                let header_height = ui.cursor().top() - content_top;
                let scroll = egui::ScrollArea::vertical().id_salt("qwen-reading-body")
                    // egui otherwise starts even a zero-duration focus animation on the next pass.
                    .animated(!local)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
                #[cfg(debug_assertions)]
                let scroll = if self.preview_tail { scroll.stick_to_bottom(true) } else { scroll };
                let body = scroll
                    .max_height((screen.height() - 48.0 - header_height - footer_height).max(0.0)).min_scrolled_height(0.0)
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width());
                        if local && editable {
                            if confirming {
                                history(ui, self);
                                return;
                            }
                            if self.transport_error.is_some() {
                                ui.strong("通信の初期化に失敗しました。ローカル保存・解析は使用できます。");
                            }
                            step(ui, "① 音声を準備する", |ui| self.preparation_ui(ui, &view, &mut actions, playing));
                            if self.speaker.is_some() && !playing && control(ui, "原音の再生を終了", "history-stop", true) {
                                actions.push(QwenAction::StopPlayback);
                            }
                            history(ui, self);
                            ui.separator();
                            ui.strong("Qwen評価（任意・外部送信）");
                            body_text(ui, "音声と英文を保存後、「音声履歴の詳細・回復」で送信内容を確認できます。保存や解析だけでは送信しません。");
                            if !self.credential_present || view.error.as_ref().is_some_and(connection_error) {
                                self.confirmation_ui(ui, &view, &mut actions);
                            }
                            return;
                        }
                        body_text(ui, "音声と例文をAlibaba Cloudへ送り、発音・強弱・リズムの改善点を確認します。採点や成績変更はしません。");
                        body_text(ui, "※送信後の取り消しは、遠隔処理の停止・課金取り消しを保証しません。");
                        if editable {
                            if !local {
                                step(ui, "① 音声を準備する", |ui| self.preparation_ui(ui, &view, &mut actions, playing));
                            }
                            step(ui, "② 送信内容を確認する", |ui| self.confirmation_ui(ui, &view, &mut actions));
                        } else {
                            let audio = self.sent_preview.as_ref().map(|p| p.audio_label.clone()).unwrap_or_else(|| self.audio_label.clone());
                            let short_audio = if audio.chars().count() > 32 { format!("{}…", audio.chars().take(32).collect::<String>()) } else { audio };
                            // New sends and terminal transitions start with closed summaries.
                            // A previous result's expanded state must not hide the next result.
                            let receipt_id = self.sent_preview.as_ref().map(|p| p.id);
                            ui.push_id(format!("{receipt_id:?}-{:?}", view.phase), |ui| {
                                let first = ui.ww_collapsing("① 音声を準備する", |ui| self.preparation_ui(ui, &view, &mut actions, playing));
                                record_rect(ctx, "qwen-preparation-summary", first.header_response.rect);
                                #[cfg(test)]
                                ctx.data_mut(|data| data.insert_temp(egui::Id::new("qwen-preparation-summary-widget-id"), first.header_response.id));
                                ui.add(egui::Label::new(format!("音声：{}", if short_audio.is_empty() { "音声なし" } else { &short_audio })).wrap());
                                let second = ui.ww_collapsing("② 送信内容を確認する", |ui| self.confirmation_ui(ui, &view, &mut actions));
                                record_rect(ctx, "qwen-confirmation-summary", second.header_response.rect);
                                #[cfg(test)]
                                ctx.data_mut(|data| data.insert_temp(egui::Id::new("qwen-confirmation-summary-widget-id"), second.header_response.id));
                            });
                        }
                        step(ui, "③ 評価結果を確認する", |ui| self.evaluation_ui(ui, &view, &mut actions));
                        #[cfg(debug_assertions)]
                        if self.preview_tail { ui.scroll_to_cursor(Some(egui::Align::Max)); }
                    });
                record_rect(ctx, "qwen-body", body.inner_rect);
                let footer = ui.scope(|ui| {
                    ui.separator();
                    if control(ui, "閉じる", "qwen-close", true) { actions.push(QwenAction::Close); }
                    ui.label(footer_note);
                });
                record_rect(ctx, "qwen-footer", footer.response.rect);
            });
        if response.should_close() || ctx.input(|i| i.viewport().close_requested()) {
            actions.push(QwenAction::ViewportClose);
        }
        self.dispatch_frame(&actions, ctx)
    }
}
#[cfg(debug_assertions)]
#[path = "../../tools/qwen-audio/tests/fixtures/reuse/mod.rs"]
pub(super) mod preview_data;
#[cfg(debug_assertions)]
pub(super) fn synthetic_dialog(entry: &Entry, state: &str, tail: bool) -> QwenDialog {
    use preview_data::{audio, Reply, Store, Wire, ASSESSED};
    // This hook exclusively constructs a fake store and fake transport. No OS credentials or HTTP.
    let reply = match state {
        "result" => Reply::Feedback(ASSESSED),
        "mismatch" => Reply::Feedback(
            r#"{"assessment":"reference_mismatch","heard_text":"Do you think we need more time?","summary":"読む予定の例文とは別の英文が聞き取れた。","strengths":[],"improvements":[],"unassessable_reason":null}"#,
        ),
        "unassessable" => Reply::Feedback(
            r#"{"assessment":"unassessable","heard_text":null,"summary":"この音声は評価できない。","strengths":[],"improvements":[],"unassessable_reason":"声を十分に聞き取れなかった。"}"#,
        ),
        "jsonfailed" => Reply::Feedback("{"),
        "fieldsfailed" => Reply::Feedback(r#"{"assessment":"assessed"}"#),
        "responsefailed" => Reply::Feedback(""),
        "failed" => Reply::Status(500),
        _ => Reply::Pending,
    };
    let store = if state == "unconfigured" {
        Store::new(None)
    } else {
        Store::configured()
    };
    let mut dialog = QwenDialog::new(entry, store, Wire::new(reply)).expect("synthetic target");
    dialog.preview_tail = tail;
    if !["input", "settings", "unconfigured"].contains(&state) {
        dialog.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let preview = dialog.controller.prepare().expect("synthetic preparation");
        if matches!(
            state,
            "running"
                | "result"
                | "failed"
                | "mismatch"
                | "unassessable"
                | "jsonfailed"
                | "fieldsfailed"
                | "responsefailed"
        ) {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            dialog
                .controller
                .human_send(preview.id, runtime.handle())
                .unwrap();
            dialog.sent_preview = Some(preview);
            dialog.runtime = Some(runtime);
        }
    }
    dialog
}
impl Drop for QwenDialog {
    fn drop(&mut self) {
        self.close();
    }
}
fn count(value: Option<u64>) -> String {
    value
        .map(|n| n.to_string())
        .unwrap_or_else(|| "未取得".into())
}
fn step(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(8.0);
    egui::Frame::group(ui.style())
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width());
                ui.strong(title);
                content(ui);
            });
        });
}
fn body_text(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(text.replace('。', "。\n").trim_end()).wrap());
}
// Presentation text is separate from SafeError's stable serialized protocol messages.
fn user_error(error: &SafeError) -> &'static str {
    use ErrorCode::*;
    match error.code() {
        InvalidReference => "参照英文は空白以外を含む10,000文字以下で入力してください。",
        AudioIo => "音声ファイルを読み取れません。",
        AudioTooLarge => "音声ファイルは6MiB以下にしてください。",
        AudioEmpty => "音声が空です。",
        AudioCorrupt => "音声の構造が壊れている、または途中で形式が変化しています。",
        AudioUnsupported => "対応するWAV・MP3・AAC・AMR・3GP/3GPP音声（1/2チャンネル・8～48kHz）を選択してください。",
        AudioTooLong => "音声は60秒以下にしてください。",
        AudioBackendUnavailable => "圧縮音声の検査・再生に必要なFFmpeg/ffprobeを利用できません。WAVは利用できます。",
        AudioDecodeTimeout => "音声の検査・復号が15秒以内に完了しませんでした。",
        AudioDecodeFailed => "音声の検査・復号に失敗しました。対応する形式・codecを確認してください。",
        AudioCleanup => "検査用の一時音声コピーを削除できませんでした。コピーが残っている可能性があります。",
        InvalidHost => "選択した地域とWorkspace API HostのHTTPS URL形式を確認してください。",
        InvalidKey => "APIキーの形式を確認してください。接続先を変更する場合は新たにキーを入力してください。",
        CredentialRead => "保存済み接続設定を読み取れません。",
        CredentialWrite => "接続設定を保存できません。旧設定を保持しました。",
        Busy => "進行中の評価があります。完了するまでお待ちください。",
        SessionNotFound => "セッションが見つかりません。",
        InvalidState => "現在の状態では操作できません。",
        GuiLaunch => "確認画面を起動できません。",
        GuiDisconnected => "確認画面との接続が切れました。",
        Authentication => "認証に失敗しました。接続設定を確認してください。",
        RateLimited => "APIの利用制限に達しました。",
        Provider => "APIが要求を受理できませんでした。",
        Network => "通信に失敗しました。",
        Timeout => "評価が180秒以内に完了しませんでした。",
        ResponseTooLarge => "API応答が上限を超えました。",
        ResponseInvalid | ResponseJsonInvalid | ResponseFieldsInvalid => "AIの評価結果を読み取れませんでした。音声の良し悪しや例文との一致は判断できません。",
        ProtocolInvalid => "通信形式を確認できません。",
        Cancelled => "評価を取り消しました。",
    }
}
fn record_rect(ctx: &egui::Context, id: &'static str, rect: egui::Rect) {
    #[cfg(test)]
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(id), rect));
    #[cfg(not(test))]
    let _ = (ctx, id, rect);
}
fn connection_error(error: &SafeError) -> bool {
    matches!(
        error.code(),
        ErrorCode::Authentication
            | ErrorCode::InvalidHost
            | ErrorCode::InvalidKey
            | ErrorCode::CredentialRead
    )
}
fn render_error(ui: &mut egui::Ui, error: &SafeError, phase: ReadingPhase, audio_available: bool) {
    egui::Frame::group(ui.style()).inner_margin(12.0).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width());
            let unreadable = matches!(error.code(), ErrorCode::ResponseInvalid | ErrorCode::ResponseJsonInvalid | ErrorCode::ResponseFieldsInvalid | ErrorCode::ProtocolInvalid);
            if unreadable {
                ui.strong("AIの回答を評価結果として読み取れませんでした");
                body_text(ui, "発音が悪いという意味ではありません。音声の良し悪しや例文との一致は判断できません。");
                body_text(ui, match error.code() {
                    ErrorCode::ResponseJsonInvalid => "確認できなかった段階：結果のJSON形式。",
                    ErrorCode::ResponseFieldsInvalid => "確認できなかった段階：結果の必須項目や内容の整合。",
                    ErrorCode::ProtocolInvalid => "確認できなかった段階：通信形式。",
                    _ => "確認できなかった段階：特定できません。原因は不明です。",
                });
            } else {
                ui.strong(user_error(error));
            }
            match phase {
                ReadingPhase::Invalidated => {
                    body_text(ui, "閉じて教材から開き直してください。以前の対象では送信しません。");
                }
                ReadingPhase::Input | ReadingPhase::Confirming if connection_error(error) => {
                    body_text(ui, "「設定のAI接続を開く」からQwen欄を確認してください。");
                }
                ReadingPhase::Input | ReadingPhase::Confirming => {
                    if audio_available { ui.label("①の「原音を聞く」で音声を確認できます。"); }
                    body_text(ui, "対応形式・音声の詳細を確認し、例文を録音するか対応する音声を選んでください。送信には改めて内容の確認が必要です。");
                }
                ReadingPhase::Failed | ReadingPhase::Cancelled | ReadingPhase::Completed => {
                    if audio_available { ui.label("①を開くと「原音を聞く」で音声を確認できます。"); }
                    body_text(ui, "「もう一度練習」から音声と例文を確認し直してください。再送には改めて送信内容の確認が必要です。");
                }
                ReadingPhase::Running => {
                    body_text(ui, "処理を中止する場合は「取消し」または「閉じる」を選んでください。");
                }
                ReadingPhase::Closed => {}
            }
            let details = ui.ww_collapsing("エラーの詳細", |ui| {
                let code = serde_json::to_string(&error.code()).unwrap_or_default();
                ui.label(format!("エラーコード：{}", code.trim_matches('"')));
            });
            record_rect(ui.ctx(), "qwen-error-details", details.header_response.rect);
        });
    });
}
fn render_result(ui: &mut egui::Ui, result: &qwen_audio::EvaluationResult, reference: &str) {
    use qwen_audio::Assessment;
    ui.strong(match result.feedback.assessment {
        Assessment::Assessed => "評価結果",
        Assessment::ReferenceMismatch => "例文と異なる英文が聞き取れた",
        Assessment::Unassessable => "この音声は評価できません",
    });
    ui.label(&result.feedback.summary);
    if result.feedback.assessment == Assessment::ReferenceMismatch {
        ui.strong("読む例文");
        ui.add(egui::Label::new(reference).wrap().selectable(true));
        body_text(ui, "この例文の発音評価は行っていません。①を開いて原音を確認し、「もう一度練習」から表示された例文を録り直すか、対応する音声を選んでください。聞き取りはAIの推定です。");
    } else if result.feedback.assessment == Assessment::Unassessable {
        body_text(
            ui,
            "①を開いて原音を確認し、「もう一度練習」から録り直すか、別の音声を選んでください。",
        );
    } else {
        body_text(
            ui,
            "改善点を確認し、「もう一度練習」から練習を続けてください。",
        );
    }
    if let Some(reason) = &result.feedback.unassessable_reason {
        ui.label(reason);
    }
    if let Some(heard) = &result.feedback.heard_text {
        ui.strong("AIが聞き取った英文（推定）");
        ui.add(egui::Label::new(heard).wrap().selectable(true));
    }
    if !result.feedback.strengths.is_empty() {
        ui.strong("良かった点");
        for text in &result.feedback.strengths {
            ui.label(format!("・{text}"));
        }
    }
    for item in &result.feedback.improvements {
        ui.add_space(8.0);
        ui.strong(format!("練習する箇所：{}", item.reference_excerpt));
        ui.label(&item.observation);
        ui.label(format!("練習方法：{}", item.practice));
    }
    body_text(
        ui,
        "AIの助言であり、発音採点の正確さを保証するものではありません。",
    );
    let details = ui.ww_collapsing("応答モデル・使用量", |ui| {
        ui.label(format!(
            "応答モデル：{} / 応答effort：{}",
            result.actual_model.as_deref().unwrap_or("未取得"),
            result.actual_effort.as_deref().unwrap_or("未取得")
        ));
        if let Some(usage) = &result.usage {
            ui.label(format!(
                "応答使用量：入力 {} / 出力 {} / 合計 {} tokens",
                count(usage.prompt_tokens),
                count(usage.completion_tokens),
                count(usage.total_tokens)
            ));
        } else {
            body_text(ui, "応答使用量：未取得。費用は推測しません。");
        }
    });
    record_rect(
        ui.ctx(),
        "qwen-response-details",
        details.header_response.rect,
    );
}
fn control(ui: &mut egui::Ui, text: &str, id: &'static str, enabled: bool) -> bool {
    let response = ui.add_enabled(
        enabled,
        Button::new(text).min_size(egui::vec2(90.0, 40.0)).wrap(),
    );
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new(id), response.rect);
        data.insert_temp(egui::Id::new(format!("{id}-widget-id")), response.id);
    });
    #[cfg(all(test, not(feature = "early-trial")))]
    super::history_jobs::ui_test_support::record(ui, id, &response);
    #[cfg(not(test))]
    let _ = id;
    response.clicked()
}
impl WordApp {
    pub(super) fn open_qwen_reading(&mut self, entry: &Entry) {
        self.note_qwen_host_coverage();
        if self.qwen_dialog.is_some() {
            return;
        }
        if self.recorder.is_some()
            || self.pending.is_some()
            || self.batch_running
            || self.session.is_some()
            || self.chat_material_open
            || self.chat_media_open
            || self.chat_context_open
            || self.pending_import.is_some()
            || self.pending_restore.is_some()
            || self.backup_restore.is_some()
            || self.color_editor.is_some()
            || self.settings_changed()
            || self.unsaved_chat_audio.is_some()
            || self.annotation.frozen()
            || !self.annotation.text.is_empty()
            || self.media_preview.is_some()
            || self.file_preview.is_some()
        {
            self.notify_blocked(
                "他の録音・処理・未保存の入力を完了してから音声評価を開いてください。",
            );
            return;
        }
        if self
            .speaker
            .stop()
            .and_then(|()| self.speaker.release_current())
            .is_err()
        {
            self.notify_error("読み上げを停止できないため、音声評価を開けません。".into());
            return;
        }
        self.speech_visible = false;
        self.settings_editor.preview_speech = false;
        let client = || ReqwestTransport::new().map(|t| Arc::new(t) as Arc<dyn Transport>);
        #[cfg(all(test, not(feature = "early-trial")))]
        let transport = self
            .history_jobs
            .test_transport
            .take()
            .unwrap_or_else(client);
        #[cfg(any(not(test), feature = "early-trial"))]
        let transport = client();
        let result = QwenDialog::with_transport(entry, self.qwen_store.clone(), transport);
        match result {
            Ok(mut dialog) => {
                dialog.bind_runtime_evidence(self.restore_runtime_evidence.clone());
                self.qwen_dialog = Some(dialog);
            }
            Err(e) => self.notify_error(user_error(&e).into()),
        }
    }
    pub(super) fn qwen_reading_window(&mut self, ctx: &egui::Context) {
        self.note_qwen_host_coverage();
        // A closing viewport cannot reliably present a new notification. Leave the flag for main.
        if !ctx.input(|i| i.viewport().close_requested())
            && qwen_audio::take_audio_cleanup_warning()
        {
            self.notify_error(
                "検査用の一時音声コピーを削除できませんでした。元の音声ファイルは変更していません。"
                    .into(),
            );
        }
        let mut navigate = false;
        #[cfg(not(feature = "early-trial"))]
        let mut local_action = None;
        #[cfg(not(feature = "early-trial"))]
        let permitted = self.local_input_permission();
        if let Some(dialog) = self.qwen_dialog.as_mut() {
            dialog.host_playback_scope_mismatch =
                !dialog.runtime_evidence_matches(&self.restore_runtime_evidence);
            let entry = self.deck.iter().find(|e| e.id == dialog.target_id);
            dialog.check_target(entry);
            #[cfg(not(feature = "early-trial"))]
            let close = {
                dialog.local_busy = self.history_jobs.media_busy() || self.history_playback.busy();
                dialog.render_with_history(
                    ctx,
                    true,
                    self.history_jobs.confirming_advice(),
                    |ui, dialog| {
                        local_action = self.history_jobs.local_input_ui(ui, dialog, &permitted);
                    },
                )
            };
            #[cfg(feature = "early-trial")]
            let close = dialog.render(ctx);
            if close {
                navigate = dialog.settings_requested;
                self.qwen_dialog = None;
                #[cfg(not(feature = "early-trial"))]
                {
                    self.close_history_detail();
                    local_action = None;
                }
            }
        }
        #[cfg(not(feature = "early-trial"))]
        self.update_local_input(local_action);
        if navigate {
            self.go_to_qwen_settings();
        }
    }
}

// C0-O author-owned: independent dialog owner/retirement tests.
#[cfg(test)]
#[path = "../../tools/qwen-audio/tests/fixtures/reuse/mod.rs"]
mod c0_fixture;

#[cfg(test)]
pub(super) mod c0_qwen_owner_tests {
    use super::super::backup_ui::{c0_evidence_tests as evidence_test, RestoreRuntimeEvidence};
    use super::*;
    use c0_fixture::{audio, Reply, Store, Wire, ASSESSED};
    use std::rc::Rc;

    // Test state setup only: exercises the preserved controller contract, never a UI send route.
    pub(in crate::app) fn send_controller_fixture(
        dialog: &mut QwenDialog,
        id: PreparedId,
        handle: &tokio::runtime::Handle,
    ) -> Result<(), SafeError> {
        let preview = dialog.controller.view().preview;
        dialog.controller.human_send(id, handle)?;
        dialog.sent_preview = preview;
        dialog.note_runtime_transition(RuntimeTransition::SendStarted);
        Ok(())
    }

    #[cfg(not(feature = "early-trial"))]
    pub(in crate::app) fn send_on_owned_runtime_fixture(
        dialog: &mut QwenDialog,
        id: PreparedId,
    ) -> Result<(), SafeError> {
        install_runtime_fixture(dialog);
        let handle = dialog.runtime.as_ref().unwrap().handle().clone();
        send_controller_fixture(dialog, id, &handle)
    }

    // The normal UI no longer creates this legacy executor. Lifecycle tests still use a real
    // registered runtime and a held blocking task; no stop acknowledgement is manufactured.
    pub(super) fn install_runtime_fixture(dialog: &mut QwenDialog) {
        assert!(dialog.runtime.is_none());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let id = RuntimeIdentity::for_runtime(&runtime);
        dialog.runtime_identity = Some(id.clone());
        dialog.runtime = Some(runtime);
        dialog.note_runtime_transition(RuntimeTransition::RuntimeStarted(id));
    }
    pub(crate) fn entry() -> Entry {
        wordweave5::model::parse_deck("id\tbase\tmeaning\tlevel\tbusiness\televated\tregister\tusage\tcontext\texample\ttranslation\tanswers\tquestion\texplanation\ttag\nc0_qwen\tbright\t明るい\t中学\tbright\tbright\t標準\t合成用法\t合成状況\tThe sun is ___.\t太陽は明るい。\tbright\t合成質問\t合成解説\t合成\n").unwrap().remove(0)
    }

    pub(crate) fn unbound() -> QwenDialog {
        QwenDialog::new(
            &entry(),
            Store::configured(),
            Wire::new(Reply::Feedback(ASSESSED)),
        )
        .unwrap()
    }

    pub(crate) fn empty_store() -> Arc<dyn CredentialStore> {
        Store::new(None)
    }

    pub(crate) fn bound(evidence: Rc<RestoreRuntimeEvidence>) -> QwenDialog {
        let mut d = unbound();
        d.bind_runtime_evidence(evidence);
        d
    }

    pub(crate) fn dto(d: &QwenDialog) -> QwenRetirementObservation {
        d.retirement_observation()
    }

    pub(crate) fn bind(d: &mut QwenDialog, evidence: Rc<RestoreRuntimeEvidence>) {
        d.bind_runtime_evidence(evidence);
    }

    fn make_result(d: &mut QwenDialog) {
        d.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let prepared = d.controller.prepare().unwrap();
        d.sent_preview = Some(prepared.clone());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        d.controller
            .human_send(prepared.id, runtime.handle())
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    tokio::task::yield_now().await;
                    d.controller.poll();
                    if d.controller.view().phase != ReadingPhase::Running {
                        break;
                    }
                }
            })
            .await
            .expect("fixture failure: synthetic response did not finish");
        });
        assert_eq!(
            d.controller.view().phase,
            ReadingPhase::Completed,
            "fixture failure: real local evaluator did not accept handwritten response"
        );
        assert_eq!(
            d.controller.view().result.unwrap().feedback.summary,
            "語尾まで聞き取れる。"
        );
    }

    #[test]
    fn c002_retirement_dto_is_non_destructive_and_initial_content_survives_close_twice_drop() {
        // The oracle is independent flag literals, never another production DTO.
        for (case, expected) in [
            (0, [false, false, false, false, false, false]),
            (1, [true, false, false, false, true, false]),
            (2, [true, false, true, false, true, true]),
            (3, [false, false, false, false, true, false]),
            (4, [false, false, false, false, false, true]),
        ] {
            let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = bound(evidence.clone());
            match case {
                1 => d.accept_recording(CapturedRecording {
                    wav: audio(),
                    warning: None,
                }),
                2 => make_result(&mut d),
                3 => d.raw_audio = Some(vec![19, 29, 39]),
                4 => {
                    let mut donor = unbound();
                    donor.accept_recording(CapturedRecording {
                        wav: audio(),
                        warning: None,
                    });
                    d.sent_preview = Some(donor.controller.prepare().unwrap());
                }
                _ => {}
            }
            let raw = d.raw_audio.clone();
            let result = d.controller.view().result.map(|r| r.feedback.summary);
            let preview = d.sent_preview.as_ref().map(|p| (p.id, p.reference.clone()));
            let before = evidence_test::probe(&evidence);
            let first = evidence_test::retirement(&dto(&d));
            assert_eq!(first.content, expected, "fixture {case}");
            assert_eq!(first.owners, [false; 4]);
            for _ in 0..3 {
                let observation = d.restore_runtime_snapshot();
                assert_eq!(observation.controller.owner(), first.owner);
                assert_eq!(observation.has_raw_audio, expected[4]);
                assert_eq!(observation.has_sent_preview, expected[5]);
                assert_eq!(evidence_test::retirement(&dto(&d)), first);
                assert_eq!(d.raw_audio, raw);
                assert_eq!(
                    d.sent_preview.as_ref().map(|p| (p.id, p.reference.clone())),
                    preview
                );
                assert_eq!(
                    d.controller.view().result.map(|r| r.feedback.summary),
                    result
                );
                assert_eq!(evidence_test::probe(&evidence), before);
            }
            d.close();
            assert!(d.raw_audio.is_none() && d.sent_preview.is_none());
            assert_eq!(d.controller.view().phase, ReadingPhase::Closed);
            let epoch = evidence_test::probe(&evidence).epoch;
            assert_eq!(
                evidence_test::owner(&evidence, first.owner).retirement,
                Some(first.clone())
            );
            d.close();
            assert_eq!(evidence_test::probe(&evidence).epoch, epoch);
            assert_eq!(
                evidence_test::owner(&evidence, first.owner).retirement,
                Some(first.clone())
            );
            drop(d);
            assert_eq!(
                evidence_test::owner(&evidence, first.owner).retirement,
                Some(first)
            );
            assert_eq!(
                evidence_test::probe(&evidence).epoch,
                epoch,
                "Drop rerecord is not a new retirement"
            );
        }
    }

    #[test]
    fn c003_close_dispatch_go_to_settings_and_drop_record_the_same_preclear_content() {
        for route in 0..3 {
            let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d =
                QwenDialog::new(&entry(), Store::new(None), Wire::new(Reply::Pending)).unwrap();
            bind(&mut d, evidence.clone());
            d.raw_audio = Some(vec![61, 62]);
            let first = evidence_test::retirement(&dto(&d));
            if route < 2 {
                let action = if route == 0 {
                    QwenAction::Close
                } else {
                    QwenAction::GoToSettings
                };
                assert!(d.dispatch_frame(&[action], &egui::Context::default()));
                assert_eq!(d.settings_requested, route == 1);
            }
            drop(d);
            assert_eq!(
                evidence_test::owner(&evidence, first.owner).retirement,
                Some(first)
            );
            evidence.collect_finished();
            assert!(!evidence_test::probe(&evidence).lost);
        }
    }

    #[test]
    fn c003_failed_retirement_retains_first_dto_and_retry_cannot_clear_loss() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = bound(evidence.clone());
        d.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let first = evidence_test::retirement(&dto(&d));
        evidence_test::hold_state_while(&evidence, || d.close());
        assert!(!d.runtime_retirement_recorded);
        assert_eq!(
            d.runtime_retirement_observation
                .as_ref()
                .map(evidence_test::retirement),
            Some(first.clone())
        );
        assert!(evidence_test::probe(&evidence).lost);
        assert!(
            d.raw_audio.is_none(),
            "ordinary close still clears the volatile UI data"
        );
        d.close();
        assert!(d.runtime_retirement_recorded);
        assert_eq!(
            evidence_test::owner(&evidence, first.owner).retirement,
            Some(first.clone())
        );
        drop(d);
        evidence.collect_finished();
        assert!(evidence_test::probe(&evidence).lost);
        assert_eq!(
            evidence_test::owner(&evidence, first.owner).retirement,
            Some(first)
        );
    }

    #[test]
    fn c003_shutdown_background_never_becomes_a_runtime_stop_ack() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = bound(evidence.clone());
        let id = d.controller.runtime_snapshot().owner();
        d.runtime = Some(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        d.close();
        assert!(d.runtime.is_none());
        assert!(evidence_test::owner(&evidence, id).runtime_unknown);
        drop(d);
        evidence.collect_finished();
        let owner = evidence_test::owner(&evidence, id);
        assert!(owner.adoption_revoked);
        assert!(owner.runtime_unknown);
        assert_ne!(
            owner.lifecycle, "Quiesced",
            "task completion is not whole-owner quiescence"
        );
    }

    #[test]
    fn c005_bind_after_activity_and_cross_scope_rebind_are_unknown() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut late = unbound();
        late.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        bind(&mut late, evidence.clone());
        assert!(evidence_test::probe(&evidence).lost);
        let first = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let second = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = bound(first.clone());
        bind(&mut d, second.clone());
        assert!(
            evidence_test::probe(&first).lost,
            "old scope cannot silently lose a live owner"
        );
        assert!(
            evidence_test::probe(&second).lost,
            "new scope cannot claim an untracked prior lifetime"
        );
    }

    #[test]
    fn c005_real_recording_accept_and_target_invalidation_advance_epoch() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = bound(evidence.clone());
        let initial = evidence_test::probe(&evidence).epoch;
        d.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let accepted = evidence_test::probe(&evidence).epoch;
        assert!(accepted > initial);
        let before_cancel = evidence_test::retirement(&dto(&d));
        d.select_audio(None);
        assert_eq!(
            evidence_test::probe(&evidence).epoch,
            accepted,
            "cancelled picker does not invent a transition"
        );
        assert_eq!(evidence_test::retirement(&dto(&d)), before_cancel);
        d.check_target(None);
        assert!(evidence_test::probe(&evidence).epoch > accepted);
        assert_eq!(
            evidence_test::owner(&evidence, before_cancel.owner).retirement,
            Some(before_cancel)
        );
        assert_eq!(d.controller.view().phase, ReadingPhase::Invalidated);
    }

    #[test]
    fn c005_actual_prepare_send_adoption_collection_and_restart_have_distinct_epochs() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let wire = Wire::new(Reply::Feedback(ASSESSED));
        let store = Store::configured();
        let mut d = QwenDialog::new(&entry(), store.clone(), wire.clone()).unwrap();
        bind(&mut d, evidence.clone());
        d.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let ctx = egui::Context::default();
        let accepted = evidence_test::probe(&evidence).epoch;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            d.render(ctx);
        });
        let id = d.controller.view().preview.unwrap().id;
        let prepared = evidence_test::probe(&evidence).epoch;
        assert!(prepared > accepted);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            d.render(ctx);
        });
        assert_eq!(d.controller.view().preview.unwrap().id, id);
        assert_eq!(
            evidence_test::probe(&evidence).epoch,
            prepared,
            "redraw is not a new prepare"
        );

        // The test controls the local executor; production dispatch/poll remain real.
        d.runtime = Some(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        #[cfg(feature = "early-trial")]
        d.dispatch_frame(&[QwenAction::Send(id)], &ctx);
        #[cfg(not(feature = "early-trial"))]
        {
            d.dispatch_frame(&[QwenAction::Send(id)], &ctx);
            assert_eq!(d.controller.view().phase, ReadingPhase::Confirming);
            assert_eq!(evidence_test::probe(&evidence).epoch, prepared);
            let handle = d.runtime.as_ref().unwrap().handle().clone();
            send_controller_fixture(&mut d, id, &handle).unwrap();
        }
        assert_eq!(d.controller.view().phase, ReadingPhase::Running);
        let started = evidence_test::probe(&evidence).epoch;
        assert!(started > prepared);
        assert_eq!(wire.count(), 0, "the controlled executor has not run yet");
        d.runtime.as_ref().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while d.controller.runtime_snapshot().worker_finished() != Some(true) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("fixture failure: synthetic worker completion");
        });
        assert_eq!(wire.count(), 1);
        assert_eq!(d.controller.view().phase, ReadingPhase::Running);
        assert_eq!(
            evidence_test::probe(&evidence).epoch,
            started,
            "task progress alone is not result adoption"
        );
        d.dispatch_frame(&[], &ctx);
        assert_eq!(d.controller.view().phase, ReadingPhase::Completed);
        let adopted = evidence_test::probe(&evidence).epoch;
        assert!(adopted > started);
        d.dispatch_frame(&[], &ctx);
        let collected = evidence_test::probe(&evidence).epoch;
        assert!(collected > adopted);
        d.dispatch_frame(&[QwenAction::Restart], &ctx);
        assert_eq!(d.controller.view().phase, ReadingPhase::Input);
        assert!(evidence_test::probe(&evidence).epoch > collected);
        assert!(d.sent_preview.is_none());
        assert_eq!(store.saves.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(wire.count(), 1);
    }

    #[test]
    fn c003_real_decoder_close_retains_same_load_completion_without_legacy_loss() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = bound(evidence.clone());
        let id = d.controller.runtime_snapshot().owner();
        let path = std::env::temp_dir().join(format!(
            "c0-never-created-{}-{}.wav",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        assert!(!path.exists(), "fixture must never read user audio");
        let epoch = evidence_test::probe(&evidence).epoch;
        d.select_audio(Some(path));
        assert!(
            d.audio_job.is_some(),
            "actual job owner exists even if error completion is queued"
        );
        assert!(evidence_test::probe(&evidence).epoch > epoch);
        let witness = d.audio_job.as_ref().unwrap().runtime_witness();
        assert!(
            d.restore_runtime_snapshot().audio_load_identity.as_ref() == Some(&witness.identity())
        );
        let initial = d.retirement_observation();
        let first = evidence_test::retirement(&dto(&d));
        assert!(first.owners[2]);
        d.close();
        drop(d);
        super::c0_audio_load_owner_tests::assert_proven_discarded(&evidence, id, &witness);
        evidence.collect_finished();
        let record = evidence_test::owner(&evidence, id);
        assert!(!record.media_lost[1]);
        assert_eq!(record.lifecycle, "Quiesced");
        assert_eq!(record.retirement, Some(first));
        assert!(
            super::super::backup_ui::c0_audio_load_evidence_tests::retirement(&evidence, id)
                == initial
        );
    }

    #[test]
    fn c005_failed_send_records_runtime_creation_but_never_a_successful_send() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let wire = Wire::new(Reply::Pending);
        let mut d = QwenDialog::new(&entry(), Store::configured(), wire.clone()).unwrap();
        bind(&mut d, evidence.clone());
        let mut donor = unbound();
        donor.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let foreign_id = donor.controller.prepare().unwrap().id;
        let before = evidence_test::probe(&evidence).epoch;
        d.dispatch_frame(&[QwenAction::Send(foreign_id)], &egui::Context::default());
        #[cfg(not(feature = "early-trial"))]
        {
            assert!(
                d.runtime.is_none(),
                "normal foreign Send cannot create runtime"
            );
            assert_eq!(evidence_test::probe(&evidence).epoch, before);
            install_runtime_fixture(&mut d);
            let handle = d.runtime.as_ref().unwrap().handle().clone();
            assert!(send_controller_fixture(&mut d, foreign_id, &handle).is_err());
        }
        assert!(d.runtime.is_some());
        assert_eq!(d.controller.view().phase, ReadingPhase::Input);
        assert!(d.sent_preview.is_none());
        assert_eq!(wire.count(), 0);
        assert_eq!(
            evidence_test::probe(&evidence).epoch,
            before + 1,
            "only RuntimeCreated; failed human_send is not SendStarted"
        );
        let id = d.controller.runtime_snapshot().owner();
        let release = super::h_q_runtime_tests::hold_runtime(&d);
        drop(d);
        evidence.collect_finished();
        assert_eq!(evidence_test::owner(&evidence, id).lifecycle, "Retiring");
        assert!(!evidence_test::owner(&evidence, id).runtime_unknown);
        release
            .send(())
            .expect("fixture: runtime remains held until explicit release");
        super::h_q_runtime_tests::collect_quiesced(&evidence, id);
        assert_eq!(wire.count(), 0);
    }
}

// I3-C0-D: independent author-owned real-load fixtures and host-path tests.
#[cfg(test)]
pub(super) mod c0_audio_load_owner_tests {
    use super::super::backup_ui::{
        c0_audio_load_evidence_tests as load_test, c0_evidence_tests as old, RestoreRuntimeEvidence,
    };
    use super::*;
    use qwen_audio::{AudioLoadReceiverState, AudioLoadThreadState, AudioLoadWitness};
    use std::{
        rc::Rc,
        time::{Duration, Instant},
    };

    pub(crate) struct Files {
        root: PathBuf,
        witnesses: Vec<AudioLoadWitness>,
    }
    impl Files {
        pub(crate) fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "ww-c0-d-{}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("synthetic.wav"), c0_fixture::audio()).unwrap();
            Self {
                root,
                witnesses: Vec::new(),
            }
        }
        pub(crate) fn path(&self, valid: bool) -> PathBuf {
            let path = self.root.join(if valid {
                "synthetic.wav"
            } else {
                "never-created.wav"
            });
            if !valid {
                assert!(!path.exists());
            }
            path
        }
        pub(crate) fn track(&mut self, w: AudioLoadWitness) {
            self.witnesses.push(w);
        }
        pub(crate) fn job(&mut self) -> AudioLoadJob {
            let job = AudioLoadJob::start(self.path(true)).unwrap();
            self.track(job.runtime_witness());
            job
        }
    }
    impl Drop for Files {
        fn drop(&mut self) {
            if std::thread::panicking() {
                // Minimal API may panic in snapshot. Preserve diagnostics instead
                // of a second panic aborting the independent RED process.
                eprintln!(
                    "fixture retained after failed test: {}",
                    self.root.display()
                );
                return;
            }
            // A timeout preserves the isolated directory for diagnosis, never counts as stopped.
            let deadline = Instant::now() + Duration::from_secs(5);
            while self
                .witnesses
                .iter()
                .any(|w| w.snapshot().thread_state() != AudioLoadThreadState::Finished)
            {
                if Instant::now() >= deadline {
                    if !std::thread::panicking() {
                        panic!(
                            "fixture: unfinished worker; retained {}",
                            self.root.display()
                        );
                    }
                    return;
                }
                std::thread::yield_now();
            }
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }
    pub(crate) fn wait(w: &AudioLoadWitness) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while w.snapshot().thread_state() != AudioLoadThreadState::Finished {
            assert!(
                Instant::now() < deadline,
                "fixture: real load did not finish"
            );
            std::thread::yield_now();
        }
    }
    pub(crate) fn assert_proven_discarded(
        e: &RestoreRuntimeEvidence,
        owner: u64,
        w: &AudioLoadWitness,
    ) {
        wait(w);
        e.collect_finished();
        let p = load_test::load(e, &w.identity());
        assert_eq!(p.owner, owner);
        assert_eq!(p.disposition, "Discarded");
        assert_eq!(w.snapshot().decoder_stopped(), Some(true));
        assert!(p.finished && p.quiesced && !p.decoder_unknown);
        assert!(w.snapshot().receiver_state() == AudioLoadReceiverState::Dropped);
        assert!(!old::owner(e, owner).media_lost[1]);
        assert_eq!(old::owner(e, owner).lifecycle, "Quiesced");
    }

    #[test]
    fn d03_real_wav_adoption_after_finished_collection_preserves_content_on_observation() {
        let mut files = Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        d.reference = "合成英文を確認する".into();
        d.select_audio(Some(files.path(true)));
        let w = d
            .audio_job
            .as_ref()
            .expect("production start")
            .runtime_witness();
        files.track(w.clone());
        assert!(d.restore_runtime_snapshot().audio_load_identity.as_ref() == Some(&w.identity()));
        let before_none = old::probe(&e).epoch;
        d.select_audio(None);
        assert!(d.audio_job.as_ref().unwrap().runtime_witness().identity() == w.identity());
        assert_eq!(old::probe(&e).epoch, before_none);
        wait(&w);
        e.collect_finished();
        let pending = load_test::load(&e, &w.identity());
        assert_eq!(pending.disposition, "Awaiting");
        assert!(!pending.quiesced);
        assert_eq!(load_test::pending_count(&e), 0);
        d.poll_audio();
        assert!(d.audio_job.is_none());
        assert!(d.raw_audio.is_some());
        let adopted = load_test::load(&e, &w.identity());
        assert_eq!(adopted.disposition, "Adopted");
        assert!(adopted.quiesced);
        assert!(w.snapshot().receiver_state() == AudioLoadReceiverState::Consumed);
        let raw = d.raw_audio.clone();
        let reference = d.reference.clone();
        let controller = d.controller.runtime_snapshot();
        let epoch = old::probe(&e).epoch;
        for _ in 0..3 {
            e.snapshot();
            d.restore_runtime_snapshot();
            d.select_audio(None);
        }
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.reference, reference);
        assert!(d.controller.runtime_snapshot() == controller);
        assert_eq!(old::probe(&e).epoch, epoch);
        assert!(
            w.snapshot().cancel_requested(),
            "completed job Drop still requests cancellation"
        );
        d.close();
    }

    #[test]
    fn d03_replacement_and_other_owner_keep_distinct_real_identities() {
        let mut files = Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut a = c0_qwen_owner_tests::bound(e.clone());
        let mut b = c0_qwen_owner_tests::bound(e.clone());
        a.select_audio(Some(files.path(true)));
        let first = a.audio_job.as_ref().unwrap().runtime_witness();
        files.track(first.clone());
        a.select_audio(Some(files.path(true)));
        let next = a.audio_job.as_ref().unwrap().runtime_witness();
        files.track(next.clone());
        b.select_audio(Some(files.path(false)));
        let other = b.audio_job.as_ref().unwrap().runtime_witness();
        files.track(other.clone());
        assert!(first.identity() != next.identity() && next.identity() != other.identity());
        wait(&first);
        wait(&next);
        wait(&other);
        e.collect_finished();
        assert_eq!(
            load_test::load(&e, &first.identity()).disposition,
            "Discarded"
        );
        for w in [&next, &other] {
            let p = load_test::load(&e, &w.identity());
            assert_eq!(p.disposition, "Awaiting");
            assert!(!p.quiesced);
        }
        b.poll_audio();
        let failed = load_test::load(&e, &other.identity());
        assert_eq!(failed.disposition, "Discarded");
        assert!(failed.quiesced);
        assert!(other.snapshot().receiver_state() == AudioLoadReceiverState::Consumed);
        assert_eq!(
            load_test::load(&e, &next.identity()).disposition,
            "Awaiting"
        );
        let owner = a.controller.runtime_snapshot().owner();
        let first_dto = a.retirement_observation();
        a.close();
        a.close();
        drop(a);
        assert_proven_discarded(&e, owner, &next);
        assert!(load_test::retirement(&e, owner) == first_dto);
        b.close();
    }

    #[test]
    fn d03_unbound_real_start_cannot_be_repaired_by_late_binding() {
        let mut files = Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::unbound();
        d.select_audio(Some(files.path(false)));
        let w = d.audio_job.as_ref().unwrap().runtime_witness();
        files.track(w.clone());
        d.bind_runtime_evidence(e.clone());
        d.close();
        drop(d);
        wait(&w);
        e.collect_finished();
        assert!(old::probe(&e).lost);
    }
}

#[cfg(test)]
pub(super) mod c0_recorder_owner_tests {
    use super::super::backup_ui::{
        c0_evidence_tests as old, c0_recorder_evidence_tests as evidence, RestoreRuntimeEvidence,
    };
    use super::*;
    use crate::media::c0_recorder_tests::{pcm, synthetic, Case};
    use crate::media::RecorderWitness;
    use std::rc::Rc;

    pub(crate) fn start(d: &mut QwenDialog, case: Case) -> RecorderWitness {
        let mut witness = None;
        d.start_recording_with(|a| {
            witness = Some(a.witness());
            synthetic(a, case)
        });
        witness.expect("real dialog must reach the injected backend")
    }
    #[test]
    fn r02_finish_adopts_pcm_and_sanitizes_device_warning() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        let w = start(
            &mut d,
            Case {
                samples: vec![11],
                tail: vec![22],
                warning: Some("SECRET-device-id".into()),
                ..Case::default()
            },
        );
        assert!(d.restore_runtime_snapshot().recorder_identity.as_ref() == Some(&w.identity()));
        d.finish_recording();
        e.collect_finished();
        assert_eq!(pcm(d.raw_audio.as_ref().unwrap()), vec![11, 22]);
        assert!(!d.notice.as_ref().unwrap().contains("SECRET"));
        let p = evidence::record(&e, &w.identity());
        assert_eq!(p.disposition, "Adopted");
        assert!(p.quiesced);
        assert!(!old::probe(&e).lost);
        assert!(!old::owner(&e, p.owner).media_lost[0]);
    }
    #[test]
    fn r02_empty_finish_discards_and_failed_replacement_preserves_old_recording() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        let first = start(&mut d, Case::default());
        let began = d.recording_started;
        let failed = start(
            &mut d,
            Case {
                build_error: true,
                ..Case::default()
            },
        );
        assert!(d.recorder.as_ref().unwrap().identity() == first.identity());
        assert_eq!(d.recording_started, began);
        e.collect_finished();
        assert_eq!(
            evidence::record(&e, &failed.identity()).disposition,
            "Discarded"
        );
        assert!(evidence::record(&e, &failed.identity()).quiesced);
        let empty = start(
            &mut d,
            Case {
                samples: vec![],
                ..Case::default()
            },
        );
        e.collect_finished();
        assert!(evidence::record(&e, &first.identity()).quiesced);
        assert_eq!(
            evidence::record(&e, &empty.identity()).disposition,
            "Active"
        );
        d.finish_recording();
        e.collect_finished();
        assert!(d.raw_audio.is_none());
        let p = evidence::record(&e, &empty.identity());
        assert_eq!(p.disposition, "Discarded");
        assert!(p.quiesced);
    }
    #[test]
    fn r02_replacement_and_other_owner_do_not_clear_new_identity() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut a = c0_qwen_owner_tests::bound(e.clone());
        let mut b = c0_qwen_owner_tests::bound(e.clone());
        let first = start(&mut a, Case::default());
        let next = start(&mut a, Case::default());
        let other = start(&mut b, Case::default());
        assert!(first.identity() != next.identity() && next.identity() != other.identity());
        e.collect_finished();
        assert!(evidence::record(&e, &first.identity()).quiesced);
        for w in [&next, &other] {
            let p = evidence::record(&e, &w.identity());
            assert_eq!(p.disposition, "Active");
            assert!(!p.quiesced);
        }
        a.close();
        e.collect_finished();
        assert!(evidence::record(&e, &next.identity()).quiesced);
        assert_eq!(
            evidence::record(&e, &other.identity()).disposition,
            "Active"
        );
        b.close();
    }
    #[test]
    fn r02_cancel_close_target_loss_and_drop_discard_real_key() {
        for action in 0..4 {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = c0_qwen_owner_tests::bound(e.clone());
            let w = start(&mut d, Case::default());
            let owner = d.controller.runtime_snapshot().owner();
            let dto = d.retirement_observation();
            match action {
                0 => {
                    d.dispatch_frame(&[QwenAction::CancelRecording], &egui::Context::default());
                }
                1 => {
                    d.close();
                    d.close();
                }
                2 => d.check_target(None),
                _ => {}
            }
            drop(d);
            e.collect_finished();
            let p = evidence::record(&e, &w.identity());
            assert_eq!(p.disposition, "Discarded");
            assert!(p.quiesced);
            assert!(!old::owner(&e, owner).media_lost[0]);
            if action != 0 {
                assert!(
                    super::super::backup_ui::c0_audio_load_evidence_tests::retirement(&e, owner)
                        == dto
                );
            }
        }
    }
    #[test]
    fn r02_unbound_recording_cannot_be_repaired_by_late_bind() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::unbound();
        start(&mut d, Case::default());
        d.bind_runtime_evidence(e.clone());
        d.close();
        e.collect_finished();
        assert!(old::probe(&e).lost);
    }
    #[test]
    fn r02_observation_preserves_audio_reference_confirmation_and_backend_calls() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        let case = Case::default();
        let p = case.probe.clone();
        let w = start(&mut d, case);
        let epoch = old::probe(&e).epoch;
        let calls = p.calls();
        for _ in 0..4 {
            d.restore_runtime_snapshot();
            e.snapshot();
            w.snapshot();
        }
        assert_eq!(p.calls(), calls);
        assert_eq!(old::probe(&e).epoch, epoch);
        d.finish_recording();
        e.collect_finished();
        let prepared = d.controller.prepare().unwrap();
        let raw = d.raw_audio.clone();
        let reference = d.reference.clone();
        let controller = d.controller.runtime_snapshot();
        let calls = p.calls();
        let epoch = old::probe(&e).epoch;
        for _ in 0..4 {
            d.restore_runtime_snapshot();
            e.snapshot();
        }
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.reference, reference);
        assert!(d.controller.runtime_snapshot() == controller);
        assert_eq!(d.controller.view().preview.unwrap().id, prepared.id);
        assert_eq!(p.calls(), calls);
        assert_eq!(old::probe(&e).epoch, epoch);
        start(&mut d, Case::default());
        assert!(!d.controller.runtime_snapshot().has_prepared());
    }
    #[test]
    fn r02_dispatch_start_rejection_is_intercepted_before_native_device() {
        crate::media::early_trial_startup_tests::isolated("app::qwen_reading_ui::c0_recorder_owner_tests::r02_dispatch_start_rejection_is_intercepted_before_native_device", |_| {
            let watch=crate::media::watch_recording_starts().unwrap();
            let e=Rc::new(RestoreRuntimeEvidence::new_qwen_scope()); let mut d=c0_qwen_owner_tests::bound(e.clone());
            d.dispatch_frame(&[QwenAction::StartRecording],&egui::Context::default());
            assert_eq!(watch.calls(),1); assert!(d.recorder.is_none()); e.collect_finished();
            assert!(!old::probe(&e).lost); assert_eq!(evidence::count(&e),1); assert!(evidence::all_quiesced(&e));
        });
    }

    #[test]
    fn r02_controller_rejection_still_adopts_playable_raw_recording() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        // Recorder supports 192 kHz; the evaluation validator supports at most 48 kHz.
        // Its rejection must preserve the playable partial recording.
        let w = start(
            &mut d,
            Case {
                sample_rate: 192000,
                samples: vec![123],
                warning: Some("synthetic device loss".into()),
                ..Case::default()
            },
        );
        d.finish_recording();
        e.collect_finished();
        let mut wav =
            hound::WavReader::new(std::io::Cursor::new(d.raw_audio.as_ref().unwrap())).unwrap();
        assert_eq!(wav.spec().sample_rate, 192000);
        assert_eq!(
            wav.samples::<i16>().collect::<Result<Vec<_>, _>>().unwrap(),
            vec![123]
        );
        assert!(!d.controller.runtime_snapshot().has_audio());
        assert!(d.notice.is_some());
        let p = evidence::record(&e, &w.identity());
        assert_eq!(p.disposition, "Adopted");
        assert!(p.quiesced);
        assert!(!old::probe(&e).lost);
    }
}

#[cfg(test)]
pub(super) mod c0_speaker_owner_tests {
    use super::super::backup_ui::{
        c0_evidence_tests as old, c0_speaker_evidence_tests as evidence, RestoreRuntimeEvidence,
    };
    use super::*;
    use crate::media::c0_speaker_tests::{synthetic, Case, Fault, Probe};
    use std::rc::Rc;
    pub(crate) fn install(d: &mut QwenDialog, case: Case) -> Arc<Probe> {
        let p = case.probe.clone();
        d.speaker_factory = Some(Box::new(move |a, w, r| synthetic(a, w, r, case)));
        p
    }
    pub(crate) fn audio_bytes() -> Vec<u8> {
        c0_fixture::audio()
    }
    fn audio(d: &mut QwenDialog) {
        d.accept_recording(CapturedRecording {
            wav: audio_bytes(),
            warning: None,
        });
    }
    #[test]
    fn s02_dispatch_play_stop_preserves_pcm_preview_reference() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        audio(&mut d);
        let preview = d.controller.prepare().unwrap();
        let raw = d.raw_audio.clone();
        let reference = d.reference.clone();
        let p = install(&mut d, Case::default());
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        let id = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
        assert!(d.restore_runtime_snapshot().speaker_identity.as_ref() == Some(&id));
        let calls = p.calls();
        let epoch = old::probe(&e).epoch;
        for _ in 0..3 {
            d.restore_runtime_snapshot();
            e.snapshot();
        }
        assert_eq!(p.calls(), calls);
        assert_eq!(old::probe(&e).epoch, epoch);
        d.dispatch_frame(&[QwenAction::StopPlayback], &egui::Context::default());
        e.collect_finished();
        assert!(d.speaker.is_none());
        assert!(evidence::record(&e, &id).quiesced);
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.reference, reference);
        assert_eq!(d.controller.view().preview.unwrap().id, preview.id);
        assert!(!old::probe(&e).lost);
    }
    #[test]
    fn s02_failed_stop_or_close_blocks_replacement_and_releases_old_player() {
        for f in [Fault::Pause, Fault::Rewind, Fault::Close] {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = c0_qwen_owner_tests::bound(e.clone());
            audio(&mut d);
            let p = install(&mut d, Case::default());
            d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
            let id = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
            *p.fault.lock().unwrap() = f;
            let next = install(&mut d, Case::default());
            d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
            assert_eq!(next.creates.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert!(d.speaker.is_none());
            assert!(d.notice.is_some());
            assert_eq!(p.calls().iter().filter(|&&x| x == "close").count(), 1);
            e.collect_finished();
            assert!(!evidence::record(&e, &id).quiesced);
            let calls = p.calls();
            d.close();
            drop(d);
            assert_eq!(p.calls(), calls);
        }
    }
    #[test]
    fn s02_old_handler_new_identity_and_frozen_close_dto_stay_separate() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        audio(&mut d);
        let p = install(
            &mut d,
            Case {
                retain: true,
                ..Case::default()
            },
        );
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        let first = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
        install(&mut d, Case::default());
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        let next = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
        assert!(first != next);
        p.late_failure();
        assert!(d.speaker.as_mut().unwrap().snapshot().is_ok());
        e.collect_finished();
        assert!(!evidence::record(&e, &first).quiesced);
        let dto = d.retirement_observation();
        let owner = dto.controller.owner();
        d.close();
        d.close();
        drop(d);
        p.release();
        e.collect_finished();
        assert!(
            super::super::backup_ui::c0_audio_load_evidence_tests::retirement(&e, owner) == dto
        );
        assert!(evidence::record(&e, &next).quiesced);
        assert!(!old::owner(&e, owner).media_lost[2]);
    }

    #[test]
    fn s02_no_audio_never_starts_and_target_loss_retires_same_player() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        let p = install(&mut d, Case::default());
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        assert_eq!(p.creates.load(std::sync::atomic::Ordering::SeqCst), 0);
        audio(&mut d);
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        let id = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
        let dto = d.retirement_observation();
        let owner = dto.controller.owner();
        d.check_target(None);
        drop(d);
        e.collect_finished();
        assert!(evidence::record(&e, &id).quiesced);
        assert!(
            super::super::backup_ui::c0_audio_load_evidence_tests::retirement(&e, owner) == dto
        );
    }

    #[test]
    fn s02_display_snapshot_error_releases_same_player_and_preserves_confirmation() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        audio(&mut d);
        let preview = d.controller.prepare().unwrap();
        let raw = d.raw_audio.clone();
        let reference = d.reference.clone();
        let p = install(&mut d, Case::default());
        let ctx = egui::Context::default();
        d.dispatch_frame(&[QwenAction::Play], &ctx);
        let id = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
        let owner = d.controller.runtime_snapshot().owner();
        *p.fault.lock().unwrap() = Fault::Snapshot;
        let before = p.calls();
        for _ in 0..3 {
            d.restore_runtime_snapshot();
            e.snapshot();
        }
        assert_eq!(
            p.calls(),
            before,
            "read-only observation cannot poll native playback"
        );
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            d.render(ctx);
        });
        assert!(d.speaker.is_none());
        assert!(d.notice.is_some());
        let calls = p.calls();
        for operation in ["snapshot", "pause", "close", "drop"] {
            assert_eq!(
                calls.iter().filter(|&&v| v == operation).count(),
                1,
                "{operation}"
            );
        }
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.reference, reference);
        assert_eq!(d.controller.view().preview.unwrap().id, preview.id);
        e.collect_finished();
        assert!(evidence::contains(&e, &id));
        assert!(!old::owner(&e, owner).media_lost[2]);
        d.close();
        drop(d);
        assert_eq!(p.calls(), calls, "release must not repeat on close or Drop");
    }

    #[cfg(not(feature = "early-trial"))]
    #[test]
    fn hpq01_registered_qwen_play_is_blocked_by_history_reservation_then_explicitly_starts() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        audio(&mut d);
        let raw = d.raw_audio.clone();
        let reference = d.reference.clone();
        let p = install(&mut d, Case::default());
        e.reserve_history_playback(8).unwrap();
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        assert_eq!(p.creates.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(d.speaker.is_none());
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.reference, reference);
        assert!(e.release_history_playback(8));
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        assert_eq!(p.creates.load(std::sync::atomic::Ordering::SeqCst), 1);
        d.dispatch_frame(&[QwenAction::StopPlayback], &egui::Context::default());
        e.collect_finished();
    }

    #[test]
    fn hpq02_foreign_owner_generation_is_not_authorized_by_another_scope() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let foreign = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        audio(&mut d);
        let p = install(&mut d, Case::default());
        let current = d.controller.runtime_snapshot();
        assert!(e
            .check_qwen_playback_start(current.owner(), current.generation())
            .is_ok());
        assert!(foreign
            .check_qwen_playback_start(current.owner(), current.generation())
            .is_err());
        // Fault injection changes only the binding. Exercise the real dispatch gate.
        for binding in [None, Some(foreign.clone())] {
            d.runtime_evidence = binding;
            d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
            assert_eq!(p.creates.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert!(d.speaker.is_none());
        }
        d.runtime_evidence = Some(e.clone());
        assert!(e
            .check_qwen_playback_start(
                current.owner(),
                current.generation().checked_add(1).unwrap()
            )
            .is_err());
    }

    #[test]
    fn hpq03_retired_qwen_handler_is_not_released_by_stop_request_or_dialog_hide() {
        struct Held(Arc<Probe>);
        impl Drop for Held {
            fn drop(&mut self) {
                self.0.release();
            }
        }
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        audio(&mut d);
        let p = install(
            &mut d,
            Case {
                retain: true,
                ..Default::default()
            },
        );
        let _release_on_unwind = Held(p.clone());
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        let id = d.speaker.as_ref().unwrap().tracked_identity().unwrap();
        d.dispatch_frame(&[QwenAction::StopPlayback], &egui::Context::default());
        e.collect_finished();
        assert!(p.calls().contains(&"close"));
        assert!(!evidence::record(&e, &id).quiesced);
        drop(d);
        e.collect_finished();
        assert!(!evidence::record(&e, &id).quiesced);
        p.release();
        e.collect_finished();
        assert!(evidence::record(&e, &id).quiesced);
    }
}

#[cfg(test)]
mod h_d_host_tests {
    use super::super::backup_ui::{
        c0_audio_load_evidence_tests as loads, c0_evidence_tests as owners, RestoreRuntimeEvidence,
    };
    use super::c0_audio_load_owner_tests::{wait, Files};
    use super::*;
    use std::rc::Rc;

    #[test]
    fn h_d_proven_decoder_close_keeps_first_identity_and_dto() {
        for valid in [false, true] {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = c0_qwen_owner_tests::bound(e.clone());
            d.select_audio(Some(files.path(valid)));
            let w = d.audio_job.as_ref().unwrap().runtime_witness();
            files.track(w.clone());
            // Finish before close so this is a deterministic normal decode, not a cancel race.
            wait(&w);
            assert_eq!(w.snapshot().decoder_stopped(), Some(true));
            let first = owners::retirement(&d.retirement_observation());
            assert!(first.owners[2]);
            d.close();
            d.close();
            drop(d);
            e.collect_finished();
            let p = loads::load(&e, &w.identity());
            assert_eq!(p.owner, first.owner);
            assert_eq!(p.disposition, "Discarded");
            assert!(p.finished && p.quiesced);
            assert!(!p.decoder_unknown);
            assert!(w.snapshot().receiver_state() == qwen_audio::AudioLoadReceiverState::Dropped);
            let owner = owners::owner(&e, first.owner);
            assert!(!owner.media_lost[1]);
            assert!(owner.adoption_revoked);
            assert_eq!(owner.lifecycle, "Quiesced");
            assert_eq!(owner.retirement, Some(first));
            let frozen = owners::probe(&e);
            for _ in 0..3 {
                e.snapshot();
            }
            assert_eq!(owners::probe(&e), frozen);
        }
    }

    #[test]
    fn h_d_decoder_finished_does_not_consume_result_or_retire_live_dialog() {
        let mut files = Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        let owner = d.controller.runtime_snapshot().owner();
        d.select_audio(Some(files.path(true)));
        let w = d.audio_job.as_ref().unwrap().runtime_witness();
        files.track(w.clone());
        wait(&w);
        e.collect_finished();
        let pending = loads::load(&e, &w.identity());
        assert!(!pending.decoder_unknown);
        assert!(!pending.quiesced);
        assert_eq!(pending.disposition, "Awaiting");
        assert_eq!(owners::owner(&e, owner).lifecycle, "Live");
        assert!(d.audio_job.is_some());
        assert!(d.raw_audio.is_none());
        assert!(w.snapshot().receiver_state() == qwen_audio::AudioLoadReceiverState::Open);
        d.poll_audio();
        let bytes = d.raw_audio.clone().expect("real RIFF adopted");
        assert!(loads::load(&e, &w.identity()).quiesced);
        let epoch = owners::probe(&e).epoch;
        for _ in 0..3 {
            e.snapshot();
            d.restore_runtime_snapshot();
        }
        assert_eq!(d.raw_audio.as_ref(), Some(&bytes));
        assert_eq!(owners::probe(&e).epoch, epoch);
        assert_eq!(owners::owner(&e, owner).lifecycle, "Live");
    }
}

#[cfg(test)]
mod h_q_runtime_tests {
    use super::super::backup_ui::{c0_evidence_tests as evidence, RestoreRuntimeEvidence};
    use super::c0_fixture::{audio, Reply, Store, Wire};
    use super::*;
    use std::{
        rc::Rc,
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn runtime_dialog(e: Rc<RestoreRuntimeEvidence>) -> (QwenDialog, Arc<Wire>) {
        let wire = Wire::new(Reply::Pending);
        let mut d = QwenDialog::new(
            &c0_qwen_owner_tests::entry(),
            Store::configured(),
            wire.clone(),
        )
        .unwrap();
        d.bind_runtime_evidence(e);
        let mut donor = c0_qwen_owner_tests::unbound();
        donor.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let foreign = donor.controller.prepare().unwrap().id;
        d.dispatch_frame(&[QwenAction::Send(foreign)], &egui::Context::default());
        #[cfg(not(feature = "early-trial"))]
        {
            assert!(d.runtime.is_none(), "normal legacy dispatch is rejected");
            c0_qwen_owner_tests::install_runtime_fixture(&mut d);
        }
        assert!(d.runtime.is_some(), "real lifecycle fixture runtime exists");
        assert_eq!(d.controller.view().phase, ReadingPhase::Input);
        assert!(d.sent_preview.is_none());
        assert_eq!(wire.count(), 0);
        (d, wire)
    }

    // Keep the actual runtime Drop from returning; no synthetic stop acknowledgement.
    // Receiver disconnect also releases the task during assertion unwinding.
    pub(super) fn hold_runtime(d: &QwenDialog) -> mpsc::Sender<()> {
        let (release, wait) = mpsc::channel();
        let (entered, ready) = mpsc::channel();
        d.runtime.as_ref().unwrap().spawn_blocking(move || {
            entered.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(5));
        });
        ready
            .recv_timeout(Duration::from_secs(5))
            .expect("fixture: blocking task entered");
        release
    }

    pub(super) fn collect_quiesced(e: &RestoreRuntimeEvidence, owner: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            e.collect_finished();
            if evidence::owner(e, owner).lifecycle == "Quiesced" {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "owner did not reach Quiesced after real release"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn h_q_registered_runtime_waits_for_drop_and_collection_with_post_zero() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let (mut d, wire) = runtime_dialog(e.clone());
        let release = hold_runtime(&d);
        let first = evidence::retirement(&d.retirement_observation());
        assert!(first.owners[0]);
        d.close();
        d.close();
        drop(d);
        e.collect_finished();
        let held = evidence::owner(&e, first.owner);
        assert!(held.adoption_revoked);
        assert!(
            !held.runtime_unknown,
            "registered pending release is known, not lost"
        );
        assert_eq!(held.lifecycle, "Retiring");
        assert_eq!(held.retirement, Some(first.clone()));
        let frozen = evidence::probe(&e);
        for _ in 0..3 {
            e.snapshot();
        }
        assert_eq!(evidence::probe(&e), frozen);
        release
            .send(())
            .expect("fixture: release still held during observation");
        // Read-only snapshots cannot collect even if the release thread has finished.
        for _ in 0..3 {
            e.snapshot();
        }
        assert_eq!(evidence::probe(&e), frozen);
        collect_quiesced(&e, first.owner);
        let terminal = evidence::owner(&e, first.owner);
        assert!(!terminal.runtime_unknown);
        assert_eq!(terminal.retirement, Some(first));
        let epoch = evidence::probe(&e).epoch;
        e.collect_finished();
        assert_eq!(
            evidence::probe(&e).epoch,
            epoch,
            "terminal collection is idempotent"
        );
        assert_eq!(wire.count(), 0);
    }

    #[test]
    fn h_q_one_runtime_release_cannot_complete_another_owner() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let (mut a, wa) = runtime_dialog(e.clone());
        let (mut b, wb) = runtime_dialog(e.clone());
        let aid = a.controller.runtime_snapshot().owner();
        let bid = b.controller.runtime_snapshot().owner();
        assert_ne!(aid, bid);
        let release_a = hold_runtime(&a);
        let release_b = hold_runtime(&b);
        a.close();
        b.close();
        drop(a);
        drop(b);
        release_a.send(()).unwrap();
        collect_quiesced(&e, aid);
        assert_eq!(evidence::owner(&e, bid).lifecycle, "Retiring");
        assert!(!evidence::owner(&e, bid).runtime_unknown);
        release_b
            .send(())
            .expect("fixture: second runtime remained held");
        collect_quiesced(&e, bid);
        assert_eq!(wa.count(), 0);
        assert_eq!(wb.count(), 0);
    }

    #[test]
    fn h_q_only_explicit_close_or_valid_settings_disposes_initial_volatile_content() {
        for route in 0..4 {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            // No credentials makes GoToSettings a valid existing action.
            let mut d = QwenDialog::new(
                &c0_qwen_owner_tests::entry(),
                Store::new(None),
                Wire::new(Reply::Pending),
            )
            .unwrap();
            d.bind_runtime_evidence(e.clone());
            d.raw_audio = Some(vec![61, 62]);
            let first = evidence::retirement(&d.retirement_observation());
            assert!(first.content[4]);
            match route {
                0 => {
                    assert!(d.dispatch_frame(&[QwenAction::Close], &egui::Context::default()));
                }
                1 => {
                    assert!(
                        d.dispatch_frame(&[QwenAction::GoToSettings], &egui::Context::default())
                    );
                }
                2 => {
                    d.close();
                }
                _ => {
                    d.check_target(None);
                }
            }
            if route >= 2 {
                // A later explicit close cannot repair an earlier unaccounted loss.
                d.dispatch_frame(&[QwenAction::Close], &egui::Context::default());
            }
            drop(d);
            e.collect_finished();
            let owner = evidence::owner(&e, first.owner);
            assert_eq!(owner.retirement, Some(first));
            assert_eq!(
                owner.lifecycle,
                if route < 2 { "Quiesced" } else { "Unknown" }
            );
        }
    }

    #[test]
    fn h_q_play_failure_waits_for_retained_handler_and_preserves_confirmation() {
        use super::super::backup_ui::c0_speaker_evidence_tests as speakers;
        use crate::media::c0_speaker_tests::{synthetic, Case, Fault};
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        d.accept_recording(CapturedRecording {
            wav: audio(),
            warning: None,
        });
        let preview = d.controller.prepare().unwrap();
        let raw = d.raw_audio.clone();
        let reference = d.reference.clone();
        let captured = Rc::new(std::cell::RefCell::new(None));
        let capture = captured.clone();
        let case = Case {
            retain: true,
            ..Case::default()
        };
        let probe = case.probe.clone();
        *probe.fault.lock().unwrap() = Fault::Play;
        d.speaker_factory = Some(Box::new(move |attempt, wav, rate| {
            *capture.borrow_mut() = Some(attempt.identity());
            synthetic(attempt, wav, rate, case)
        }));
        d.dispatch_frame(&[QwenAction::Play], &egui::Context::default());
        let key = captured
            .borrow()
            .clone()
            .expect("actual Play entered factory");
        assert!(d.speaker.is_none());
        assert!(d.notice.is_some());
        assert!(speakers::contains(&e, &key));
        e.collect_finished();
        assert!(
            !speakers::record(&e, &key).quiesced,
            "retained handler is still live"
        );
        let calls = probe.calls();
        assert_eq!(calls.iter().filter(|&&v| v == "close").count(), 1);
        let epoch = evidence::probe(&e).epoch;
        for _ in 0..3 {
            e.snapshot();
            d.restore_runtime_snapshot();
        }
        assert_eq!(evidence::probe(&e).epoch, epoch);
        assert_eq!(probe.calls(), calls);
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.reference, reference);
        assert_eq!(d.controller.view().preview.unwrap().id, preview.id);
        probe.release();
        e.collect_finished();
        assert!(speakers::record(&e, &key).quiesced);
        assert_eq!(d.raw_audio, raw);
        assert_eq!(d.controller.view().preview.unwrap().id, preview.id);
        assert_eq!(
            probe.calls(),
            calls,
            "collection cannot close the player twice"
        );
    }

    #[test]
    fn h_q_release_faults_remain_unknown_after_another_owner_completes() {
        for fault in [
            RuntimeReleaseFault::Spawn,
            RuntimeReleaseFault::Handoff,
            RuntimeReleaseFault::Panic,
        ] {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let (mut d, wire) = runtime_dialog(e.clone());
            let release = hold_runtime(&d);
            let key = d
                .runtime_identity
                .clone()
                .expect("real registered runtime key");
            let first = d.retirement_observation();
            let owner = first.controller.owner();
            assert!(first.runtime_identity.as_ref() == Some(&key));
            d.release_fault = Some(fault);
            d.close();
            assert!(d.runtime.is_none());
            // If close synchronously drops runtime, the five-second guard has already expired
            // and this send fails. Elapsed wall time itself is not the stopping oracle.
            release
                .send(())
                .expect("close must not synchronously wait for runtime Drop");
            drop(d);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                e.collect_finished();
                if evidence::owner(&e, owner).runtime_unknown {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "release failure was not recorded"
                );
                std::thread::yield_now();
            }
            let failed = evidence::owner(&e, owner);
            assert_eq!(failed.lifecycle, "Unknown");
            assert_eq!(failed.retirement, Some(evidence::retirement(&first)));
            let (mut good, good_wire) = runtime_dialog(e.clone());
            let good_owner = good.controller.runtime_snapshot().owner();
            good.close();
            drop(good);
            collect_quiesced(&e, good_owner);
            assert!(evidence::owner(&e, owner).runtime_unknown);
            assert_eq!(evidence::owner(&e, owner).lifecycle, "Unknown");
            assert_eq!(wire.count(), 0);
            assert_eq!(good_wire.count(), 0);
        }
    }

    #[test]
    fn h_q_actual_viewport_close_keeps_unaccounted_content_unknown() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = c0_qwen_owner_tests::bound(e.clone());
        d.raw_audio = Some(vec![61, 62]);
        let owner = d.controller.runtime_snapshot().owner();
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        let mut closed = false;
        let _ = ctx.run(input, |ctx| {
            closed = d.render(ctx);
        });
        assert!(closed, "real viewport close route must be reached");
        let first = d
            .runtime_retirement_observation
            .as_ref()
            .expect("first retirement retained");
        assert!(first.has_raw_audio);
        assert!(!first.explicit_discard);
        drop(d);
        e.collect_finished();
        assert_eq!(evidence::owner(&e, owner).lifecycle, "Unknown");
    }
}
