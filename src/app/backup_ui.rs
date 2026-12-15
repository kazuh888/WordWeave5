use super::*;
use crate::media::{RecorderIdentity, RecorderOutcome, RecorderRelease, RecorderWitness};
use crate::media::{
    SpeakerHandler, SpeakerIdentity, SpeakerObservation, SpeakerPlayer, SpeakerStart, SpeakerStop,
    SpeakerWitness,
};
use qwen_audio::{
    AudioLoadIdentity, AudioLoadReceiverState, AudioLoadThreadState, AudioLoadWitness,
};
use wordweave5::backup;

use super::qwen_reading_ui::{QwenRetirementObservation, QwenRuntimeSnapshot};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
};
use wordweave5::qwen_reading::{
    ReadingPhase, ReadingRetirementState, ReadingRuntimeSnapshot, ReadingRuntimeWitness,
};

#[derive(Clone, Copy)]
pub(super) enum RestoreRuntimeDecision {
    Ready,
    Blocked,
    Unknown,
}
// Display and comparison evidence only. No apply capability is attached to a snapshot.
#[derive(Clone)]
pub(super) struct RestoreRuntimeSnapshot {
    decision: RestoreRuntimeDecision,
    busy_reasons: Vec<&'static str>,
    unknown_reasons: Vec<&'static str>,
    unsaved_reasons: Vec<&'static str>,
    evidence: RuntimeEvidenceSnapshot,
    shared_speaker: media::SharedSpeakerObservation,
    qwen: Option<QwenRuntimeSnapshot>,
    progress_drafts_in_preservation_scope: bool,
    #[cfg(not(feature = "early-trial"))]
    history: history_jobs::HistoryObservation,
}
impl RestoreRuntimeSnapshot {
    pub(super) fn decision(&self) -> RestoreRuntimeDecision {
        self.decision
    }
    fn same_ready_state(&self, other: &Self) -> bool {
        matches!(self.decision, RestoreRuntimeDecision::Ready)
            && matches!(other.decision, RestoreRuntimeDecision::Ready)
            && Rc::ptr_eq(&self.evidence.scope, &other.evidence.scope)
            && self.evidence.epoch == other.evidence.epoch
            && self.evidence.speakers == other.evidence.speakers
            && self.evidence.recorders == other.evidence.recorders
            && self.evidence.audio_loads == other.evidence.audio_loads
            && self.shared_speaker == other.shared_speaker
            && self.same_history(other)
            && self.evidence.owners.len() == other.evidence.owners.len()
            && self.evidence.owners.iter().all(|(id, a)| {
                other.evidence.owners.get(id).is_some_and(|b| {
                    a.generation == b.generation
                        && a.lifecycle == b.lifecycle
                        && a.adoption_revoked == b.adoption_revoked
                        && a.runtime_identity == b.runtime_identity
                        && a.runtime_stopped == b.runtime_stopped
                        && a.task_state == b.task_state
                })
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeOwnerState {
    NeverStarted,
    Live,
    Retiring,
    Quiesced,
    Unknown,
}
#[derive(Clone)]
struct RuntimeOwnerSnapshot {
    runtime_identity: Option<RuntimeIdentity>,
    runtime_stopped: bool,
    generation: u64,
    lifecycle: RuntimeOwnerState,
    adoption_revoked: bool,
    retirement: Option<QwenRetirementObservation>,
    runtime_shutdown_unobserved: bool,
    media_owner_lost: [bool; 3],
    media_present: [bool; 3],
    runtime_created: bool,
    task_state: ReadingRetirementState,
}
// The allocation prevents ABA after Tokio reuses an id. Check the native id
// as well, so replacing the runtime without its registration is detectable.
#[derive(Clone, Debug)]
pub(super) struct RuntimeIdentity {
    allocation: Rc<()>,
    native: Option<tokio::runtime::Id>,
}
impl RuntimeIdentity {
    pub(super) fn for_runtime(runtime: &tokio::runtime::Runtime) -> Self {
        Self {
            allocation: Rc::new(()),
            native: Some(runtime.handle().id()),
        }
    }
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self {
            allocation: Rc::new(()),
            native: None,
        }
    }
    pub(super) fn matches(&self, runtime: &tokio::runtime::Runtime) -> bool {
        self.native == Some(runtime.handle().id())
    }
}
impl PartialEq for RuntimeIdentity {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.allocation, &other.allocation)
    }
}
impl Eq for RuntimeIdentity {}

struct RuntimeOwnerRecord {
    observation: RuntimeOwnerSnapshot,
}
struct RuntimeEvidenceState {
    epoch: u64,
    host_workers: BTreeMap<u64, HostWorker>,
    owners: BTreeMap<u64, RuntimeOwnerRecord>,
    // Actual custody awaiting collection. Completed owner history remains in
    // owners, but does not participate in the per-frame collection scan.
    witnesses: BTreeMap<u64, ReadingRuntimeWitness>,
    runtime_releases: BTreeMap<u64, (RuntimeIdentity, std::thread::JoinHandle<()>)>,
    recorders: HashMap<RecorderIdentity, RecorderRecord>,
    recorder_witnesses: HashMap<RecorderIdentity, RecorderWitness>,
    speakers: HashMap<SpeakerIdentity, SpeakerRecord>,
    speaker_witnesses: HashMap<SpeakerIdentity, SpeakerWitness>,
    audio_loads: HashMap<AudioLoadIdentity, AudioLoadRecord>,
    audio_load_witnesses: HashMap<qwen_audio::AudioLoadIdentity, qwen_audio::AudioLoadWitness>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpeakerDisposition {
    Starting,
    Active,
    Retired,
}
#[derive(Clone, PartialEq, Eq)]
struct SpeakerRecord {
    owner: u64,
    start_generation: u64,
    disposition: SpeakerDisposition,
    observation: SpeakerObservation,
    collected: bool,
    quiesced: bool,
    lost: bool,
}
impl SpeakerRecord {
    fn observe(&self, id: &SpeakerIdentity, witness: Option<&SpeakerWitness>) -> Self {
        let mut record = self.clone();
        match witness {
            Some(w) if !self.collected && &w.identity() == id => {
                record.observation = w.observation();
                record.lost |= record.observation.lost;
            }
            None if self.collected => {}
            _ => record.lost = true,
        }
        record.quiesced &= !record.lost;
        record
    }
    fn failed(&self) -> bool {
        self.lost
            || self.observation.stop == SpeakerStop::Failed
            || self.observation.player == SpeakerPlayer::CloseFailed
    }
    fn active(&self) -> bool {
        let o = self.observation;
        !self.failed()
            && o.start == SpeakerStart::Started
            && o.player == SpeakerPlayer::Held
            && !o.refs_released
            && o.stop == SpeakerStop::NotRequested
    }
    fn released(&self) -> bool {
        let o = self.observation;
        if self.disposition != SpeakerDisposition::Retired
            || self.failed()
            || !o.refs_released
            || o.handler == SpeakerHandler::Held
        {
            return false;
        }
        match o.start {
            SpeakerStart::Failed => {
                o.player == SpeakerPlayer::Closed
                    || (o.player == SpeakerPlayer::NotCreated
                        && o.handler == SpeakerHandler::NotInstalled)
            }
            SpeakerStart::Started => {
                o.stop == SpeakerStop::Succeeded
                    && o.player == SpeakerPlayer::Closed
                    && o.handler == SpeakerHandler::Released
            }
            SpeakerStart::Pending => false,
        }
    }
}
fn speaker_matches(
    speakers: &HashMap<SpeakerIdentity, SpeakerRecord>,
    owner: u64,
    present: bool,
    dialog_present: bool,
    identity: Option<&SpeakerIdentity>,
) -> bool {
    let mut pending = speakers
        .iter()
        .filter(|(_, r)| r.owner == owner && r.disposition != SpeakerDisposition::Retired);
    match (identity, pending.next()) {
        (None, None) => !present && !dialog_present,
        (Some(id), Some((key, r))) => {
            present
                && dialog_present
                && key == id
                && r.disposition == SpeakerDisposition::Active
                && r.active()
                && pending.next().is_none()
        }
        _ => false,
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecorderDisposition {
    Starting,
    Active,
    Handling,
    Adopted,
    Discarded,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum RecorderOwner {
    Host,
    Qwen(u64),
}
#[derive(Clone, PartialEq, Eq)]
struct RecorderRecord {
    owner: RecorderOwner,
    start_generation: u64,
    disposition: RecorderDisposition,
    release: RecorderRelease,
    outcome: RecorderOutcome,
    data_gone: bool,
    error_gone: bool,
    collected: bool,
    quiesced: bool,
    lost: bool,
}
impl RecorderRecord {
    fn observe(&self, id: &RecorderIdentity, witness: Option<&RecorderWitness>) -> Self {
        let mut value = self.clone();
        match witness {
            Some(w) if !self.collected && &w.identity() == id => {
                let live = w.snapshot();
                value.release = live.release;
                value.outcome = live.outcome;
                value.data_gone = live.data_gone;
                value.error_gone = live.error_gone;
                value.lost |= live.release == RecorderRelease::Unknown
                    || live.outcome == RecorderOutcome::Unknown;
            }
            None if self.collected => {}
            _ => value.lost = true,
        }
        value.quiesced &= !value.lost;
        value
    }
    fn released(&self) -> bool {
        use RecorderOutcome::*;
        self.data_gone
            && self.error_gone
            && matches!(
                (self.release, self.outcome),
                (
                    RecorderRelease::DropReturned,
                    StartFailed | Captured | Failed | Dropped
                ) | (RecorderRelease::NoStream, StartFailed)
            )
    }
    fn finalize(&mut self) {
        self.quiesced = self.collected
            && !self.lost
            && matches!(
                (self.disposition, self.outcome),
                (RecorderDisposition::Adopted, RecorderOutcome::Captured)
                    | (
                        RecorderDisposition::Discarded,
                        RecorderOutcome::StartFailed
                            | RecorderOutcome::Failed
                            | RecorderOutcome::Dropped
                    )
            );
    }
}

fn recorder_matches(
    records: &HashMap<RecorderIdentity, RecorderRecord>,
    owner: RecorderOwner,
    present: bool,
    dialog_present: bool,
    identity: Option<&RecorderIdentity>,
) -> bool {
    use RecorderDisposition::*;
    let mut pending = records
        .iter()
        .filter(|(_, r)| r.owner == owner && matches!(r.disposition, Starting | Active | Handling));
    match (identity, pending.next()) {
        (None, None) => !present && !dialog_present,
        (Some(id), Some((key, r))) => {
            present
                && dialog_present
                && key == id
                && r.disposition == Active
                && r.outcome == RecorderOutcome::Open
                && !r.lost
                && pending.next().is_none()
        }
        _ => false,
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioLoadDisposition {
    Awaiting,
    Handling,
    Adopted,
    Discarded,
}
#[derive(Clone)]
struct AudioLoadRecord {
    owner: u64,
    // Historical start generation; adoption may legitimately advance the controller.
    start_generation: u64,
    disposition: AudioLoadDisposition,
    thread_state: qwen_audio::AudioLoadThreadState,
    quiesced: bool,
    decoder_stop_unobserved: bool,
    // Retained for later receiver/adoption validation, not per-frame completion polling.
    witness: Option<AudioLoadWitness>,
    receiver_state: AudioLoadReceiverState,
    cancel_requested: bool,
    thread_collected: bool,
    lost: bool,
}
// A frozen projection contains values only, never live read capabilities.
#[derive(Clone, PartialEq, Eq)]
struct AudioLoadObservation {
    owner: u64,
    start_generation: u64,
    disposition: AudioLoadDisposition,
    thread_state: AudioLoadThreadState,
    thread_collected: bool,
    receiver_state: AudioLoadReceiverState,
    // Last observed value for finalized history, not a claim about later token changes.
    cancel_requested: bool,
    quiesced: bool,
    decoder_stop_unobserved: bool,
    lost: bool,
}
impl AudioLoadDisposition {
    fn terminal(self) -> bool {
        matches!(self, Self::Adopted | Self::Discarded)
    }
    fn accepts_receiver(self, receiver: AudioLoadReceiverState) -> bool {
        match self {
            Self::Adopted => receiver == AudioLoadReceiverState::Consumed,
            Self::Discarded => receiver != AudioLoadReceiverState::Open,
            _ => false,
        }
    }
}
impl AudioLoadRecord {
    fn observe(&self) -> AudioLoadObservation {
        let live = self.witness.as_ref().map(|w| w.snapshot());
        let thread_state = live
            .as_ref()
            .map_or(self.thread_state, |s| s.thread_state());
        let receiver_state = live
            .as_ref()
            .map_or(self.receiver_state, |s| s.receiver_state());
        AudioLoadObservation {
            owner: self.owner,
            start_generation: self.start_generation,
            disposition: self.disposition,
            thread_state,
            thread_collected: self.thread_collected,
            receiver_state,
            cancel_requested: live
                .as_ref()
                .map_or(self.cancel_requested, |s| s.cancel_requested()),
            quiesced: self.quiesced && thread_state == AudioLoadThreadState::Finished,
            decoder_stop_unobserved: self.decoder_stop_unobserved,
            lost: self.lost,
        }
    }
    fn finalize(&mut self) {
        let complete =
            self.thread_collected && self.disposition.accepts_receiver(self.receiver_state);
        self.quiesced = complete && !self.lost;
        if complete {
            // Receiver terminal states cannot change; the frozen evidence suffices now.
            self.witness = None;
        }
    }
}
pub(super) struct RestoreRuntimeEvidence {
    #[cfg(not(feature = "early-trial"))]
    pub(super) advice_owner: RefCell<std::rc::Weak<history_jobs::AdviceConsent>>,
    scope: Rc<()>,
    history_output: Rc<Cell<Option<u64>>>,
    #[cfg(not(feature = "early-trial"))]
    last_history_playback: Cell<u64>,
    state: RefCell<RuntimeEvidenceState>,
    coverage_lost: Cell<bool>,
    last_epoch: Cell<u64>,
    #[cfg(test)]
    host_attempts: Cell<usize>,
    #[cfg(test)]
    host_fail: Cell<bool>,
    #[cfg(test)]
    host_release: Cell<Option<std::sync::mpsc::Receiver<()>>>,
}
#[derive(Clone)]
pub(super) struct RuntimeEvidenceSnapshot {
    scope: Rc<()>,
    epoch: u64,
    coverage_lost: bool,
    qwen_never_started: bool,
    host_workers_pending: bool,
    owners: BTreeMap<u64, RuntimeOwnerSnapshot>,
    speakers: HashMap<SpeakerIdentity, SpeakerRecord>,
    recorders: HashMap<RecorderIdentity, RecorderRecord>,
    audio_loads: HashMap<qwen_audio::AudioLoadIdentity, AudioLoadObservation>,
}
pub(super) enum RuntimeTransition {
    SpeakerStarted(SpeakerIdentity),
    ControllerChanged,
    SendStarted,
    ResultAdopted,
    LocalTaskCollected,
    MediaOwnerChanged {
        kind: MediaOwnerKind,
        present: bool,
        lost: bool,
    },
    RuntimeStarted(RuntimeIdentity),
    RuntimeCreated,
}
#[derive(Clone, Copy)]
pub(super) enum MediaOwnerKind {
    Recorder,
    AudioLoad,
    Speaker,
}
impl MediaOwnerKind {
    fn index(self) -> usize {
        match self {
            Self::Recorder => 0,
            Self::AudioLoad => 1,
            Self::Speaker => 2,
        }
    }
}
pub(super) enum RetirementRecordOutcome {
    Recorded,
    AlreadyRecorded,
    Lost,
}
struct HostWorker {
    handle: Option<std::thread::JoinHandle<()>>,
    codex: wordweave5::codex::CodexWorkerWitness,
    #[cfg(not(feature = "early-trial"))]
    recorded_playback: bool,
}
impl HostWorker {
    // Checked only by the ordinary UI collector. Reading a snapshot never joins.
    fn collect(&mut self) -> Option<bool> {
        if let Some(handle) = &self.handle {
            if !handle.is_finished() {
                return Some(false);
            }
            if self.handle.take()?.join().is_err() {
                return None;
            }
        }
        self.codex.poll_stopped()
    }
}

impl RestoreRuntimeEvidence {
    pub(super) fn history_output(&self) -> &Rc<Cell<Option<u64>>> {
        &self.history_output
    }

    pub(super) fn history_playback_generation(&self) -> Option<u64> {
        self.history_output.get()
    }

    pub(super) fn check_history_output_available(&self) -> Result<(), String> {
        if self.history_playback_generation().is_some() {
            return Err("履歴の原音再生が終了してから操作してください。".into());
        }
        Ok(())
    }

    // The playback owner acquires this before stopping any prior output.
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn reserve_history_playback(&self, generation: u64) -> Result<(), String> {
        self.check_history_output_available()?;
        if generation <= self.last_history_playback.get() || generation == u64::MAX {
            return Err("履歴の再生番号を確定できません。".into());
        }
        if self.coverage_lost.get() || !self.history_transition() {
            return Err("再生の管理状態を確認できません。".into());
        }
        self.last_history_playback.set(generation);
        self.history_output.set(Some(generation));
        Ok(())
    }

    // The playback owner calls this only after collecting this generation.
    #[cfg(not(feature = "early-trial"))]
    pub(super) fn release_history_playback(&self, generation: u64) -> bool {
        if self.history_playback_generation() != Some(generation)
            || self.coverage_lost.get()
            || !self.history_transition()
        {
            return false;
        }
        self.history_output.set(None);
        true
    }

    #[cfg(not(feature = "early-trial"))]
    pub(super) fn history_recorded_output_pending(&self) -> Result<bool, &'static str> {
        let state = self
            .state
            .try_borrow()
            .map_err(|_| "Playback evidence unavailable")?;
        if self.coverage_lost.get() || state.epoch == u64::MAX {
            return Err("Playback evidence unavailable");
        }
        Ok(state
            .host_workers
            .values()
            .any(|worker| worker.recorded_playback))
    }

    #[cfg(not(feature = "early-trial"))]
    pub(super) fn history_prior_output_pending(&self) -> Result<bool, &'static str> {
        let state = self
            .state
            .try_borrow()
            .map_err(|_| "Playback evidence unavailable")?;
        if self.coverage_lost.get() || state.epoch == u64::MAX {
            return Err("Playback evidence unavailable");
        }
        let mut pending = state
            .host_workers
            .values()
            .any(|worker| worker.recorded_playback);
        for (id, record) in &state.speakers {
            let observed = record.observe(id, state.speaker_witnesses.get(id));
            if observed.failed() {
                return Err("Qwen playback evidence unavailable");
            }
            pending |= !(observed.collected && observed.quiesced);
        }
        Ok(pending)
    }

    pub(super) fn check_qwen_playback_start(
        &self,
        owner: u64,
        generation: u64,
    ) -> Result<(), String> {
        self.check_history_output_available()?;
        let state = self
            .state
            .try_borrow()
            .map_err(|_| "音声出力を確認できません。")?;
        let registered = !self.coverage_lost.get()
            && state.epoch < u64::MAX
            && state.owners.get(&owner).is_some_and(|r| {
                r.observation.retirement.is_none() && r.observation.generation == generation
            })
            && state.witnesses.get(&owner).is_some_and(|w| {
                let current = w.snapshot();
                current.owner() == owner
                    && current.generation() == generation
                    && current.state() == ReadingRetirementState::OwnerAlive
            });
        if !registered {
            self.mark_lost();
            return Err("音声出力の登録を確認できません。".into());
        }
        Ok(())
    }

    #[cfg(not(feature = "early-trial"))]
    pub(super) fn history_transition(&self) -> bool {
        let before = self.last_epoch.get();
        self.host_transition();
        self.last_epoch.get() > before && self.last_epoch.get() < u64::MAX
    }

    pub(super) fn host_transition(&self) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        if !self.advance(&mut state) || state.epoch == u64::MAX {
            self.mark_lost();
        }
    }

    pub(super) fn spawn_host_worker(
        &self,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        self.spawn_host_worker_kind(false, work)
    }

    pub(super) fn spawn_recorded_playback_worker(
        &self,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        self.check_history_output_available()
            .map_err(std::io::Error::other)?;
        self.spawn_host_worker_kind(true, work)
    }

    fn spawn_host_worker_kind(
        &self,
        #[cfg_attr(feature = "early-trial", allow(unused_variables))] recorded_playback: bool,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        let mut state = self.state.try_borrow_mut().map_err(|_| {
            self.mark_lost();
            std::io::Error::other("host evidence unavailable")
        })?;
        if !self.advance(&mut state)
            || state.epoch == u64::MAX
            || state.host_workers.contains_key(&state.epoch)
        {
            self.mark_lost();
            return Err(std::io::Error::other("host worker identity unavailable"));
        }
        let id = state.epoch;
        let codex = wordweave5::codex::CodexWorkerWitness::new();
        let witness = codex.clone();
        #[cfg(test)]
        let release = self.host_release.take();
        // Hold exclusive access across spawn and registration so a successfully
        // started thread can never race a second borrow for its table entry.
        let spawn = || {
            std::thread::Builder::new().spawn(move || {
                witness.run_tracked(work);
                #[cfg(test)]
                if let Some(release) = release {
                    let _ = release.recv_timeout(Duration::from_secs(5));
                }
            })
        };
        #[cfg(test)]
        let spawn = || {
            self.host_attempts.set(self.host_attempts.get() + 1);
            if self.host_fail.get() {
                return Err(std::io::Error::other("injected host spawn failure"));
            }
            spawn()
        };
        match spawn() {
            Ok(handle) => {
                state.host_workers.insert(
                    id,
                    HostWorker {
                        handle: Some(handle),
                        codex,
                        #[cfg(not(feature = "early-trial"))]
                        recorded_playback,
                    },
                );
                Ok(())
            }
            Err(error) => {
                if !self.advance(&mut state) || state.epoch == u64::MAX {
                    self.mark_lost();
                }
                Err(error)
            }
        }
    }

    #[cfg(test)]
    pub(super) fn test_fail_host_spawns(&self, fail: bool) {
        self.host_fail.set(fail);
    }
    #[cfg(test)]
    pub(super) fn test_host_spawn_attempts(&self) -> usize {
        self.host_attempts.get()
    }
    #[cfg(test)]
    pub(super) fn test_hold_host_worker(&self, release: std::sync::mpsc::Receiver<()>) {
        self.host_release.set(Some(release));
    }
    #[cfg(test)]
    pub(super) fn test_host_workers(&self) -> (usize, bool) {
        self.state.try_borrow().map_or((0, true), |s| {
            (
                s.host_workers.len(),
                self.coverage_lost.get() || s.epoch == u64::MAX,
            )
        })
    }
}

impl RestoreRuntimeEvidence {
    pub(super) fn new_qwen_scope() -> Self {
        Self {
            #[cfg(not(feature = "early-trial"))]
            advice_owner: RefCell::default(),
            scope: Rc::new(()),
            history_output: Rc::default(),
            #[cfg(not(feature = "early-trial"))]
            last_history_playback: Cell::new(0),
            state: RefCell::new(RuntimeEvidenceState {
                epoch: 0,
                host_workers: BTreeMap::new(),
                owners: BTreeMap::new(),
                witnesses: BTreeMap::new(),
                runtime_releases: BTreeMap::new(),
                recorders: HashMap::new(),
                recorder_witnesses: HashMap::new(),
                speakers: HashMap::new(),
                speaker_witnesses: HashMap::new(),
                audio_load_witnesses: HashMap::new(),
                audio_loads: HashMap::new(),
            }),
            coverage_lost: Cell::new(false),
            last_epoch: Cell::new(0),
            #[cfg(test)]
            host_attempts: Cell::new(0),
            #[cfg(test)]
            host_fail: Cell::new(false),
            #[cfg(test)]
            host_release: Cell::new(None),
        }
    }
    pub(super) fn mark_lost(&self) {
        self.coverage_lost.set(true);
    }
    fn lose_speaker(&self, state: &mut RuntimeEvidenceState, id: &SpeakerIdentity) {
        self.mark_lost();
        if let Some(r) = state.speakers.get_mut(id) {
            r.lost = true;
            r.quiesced = false;
        }
    }
    #[cfg(test)]
    pub(super) fn register_speaker(&self, owner: u64, generation: u64, witness: SpeakerWitness) {
        self.try_register_speaker(owner, generation, witness);
    }

    pub(super) fn try_register_speaker(
        &self,
        owner: u64,
        generation: u64,
        witness: SpeakerWitness,
    ) -> bool {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return false;
        };
        let id = witness.identity();
        let observation = witness.observation();
        let valid = generation != u64::MAX
            && state.owners.get(&owner).is_some_and(|r| {
                r.observation.retirement.is_none()
                    && r.observation.generation == generation
                    && !r.observation.media_present[2]
            })
            && state.witnesses.get(&owner).is_some_and(|w| {
                let current = w.snapshot();
                current.owner() == owner
                    && current.generation() == generation
                    && current.state() == ReadingRetirementState::OwnerAlive
            })
            && observation == SpeakerObservation::default()
            && !state.speakers.contains_key(&id)
            && !state.speaker_witnesses.contains_key(&id)
            && !state
                .speakers
                .values()
                .any(|r| r.owner == owner && r.disposition != SpeakerDisposition::Retired);
        if !valid {
            self.lose_speaker(&mut state, &id);
            return false;
        }
        if !self.advance(&mut state) || state.epoch == u64::MAX {
            self.mark_lost();
            return false;
        }
        state.speakers.insert(
            id.clone(),
            SpeakerRecord {
                owner,
                start_generation: generation,
                observation,
                disposition: SpeakerDisposition::Starting,
                collected: false,
                quiesced: false,
                lost: false,
            },
        );
        state.speaker_witnesses.insert(id, witness);
        true
    }
    fn activate_speaker(&self, state: &mut RuntimeEvidenceState, owner: u64, id: &SpeakerIdentity) {
        let Some(record) = state.speakers.get(id) else {
            self.mark_lost();
            return;
        };
        let mut record = record.observe(id, state.speaker_witnesses.get(id));
        let valid = record.owner == owner
            && record.disposition == SpeakerDisposition::Starting
            && record.active()
            && state.owners.get(&owner).is_some_and(|host| {
                host.observation.retirement.is_none()
                    && host.observation.generation == record.start_generation
                    && !host.observation.media_present[2]
            })
            && state.witnesses.get(&owner).is_some_and(|w| {
                let current = w.snapshot();
                current.owner() == owner
                    && current.state() == ReadingRetirementState::OwnerAlive
                    && current.generation() == record.start_generation
            });
        if !valid {
            self.lose_speaker(state, id);
            return;
        }
        if !self.advance(state) {
            return;
        }
        record.disposition = SpeakerDisposition::Active;
        state.speakers.insert(id.clone(), record);
        state
            .owners
            .get_mut(&owner)
            .unwrap()
            .observation
            .media_present[2] = true;
    }
    pub(super) fn retire_speaker(&self, owner: u64, id: &SpeakerIdentity) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let (Some(record), Some(host)) = (state.speakers.get(id), state.owners.get(&owner)) else {
            self.lose_speaker(&mut state, id);
            return;
        };
        let mut record = record.observe(id, state.speaker_witnesses.get(id));
        if record.owner != owner || record.lost {
            self.lose_speaker(&mut state, id);
            return;
        }
        if record.disposition == SpeakerDisposition::Retired {
            return;
        }
        let o = record.observation;
        let valid = match record.disposition {
            SpeakerDisposition::Starting => {
                o.start == SpeakerStart::Failed && host.observation.retirement.is_none()
            }
            SpeakerDisposition::Active => {
                o.start == SpeakerStart::Started
                    && host.observation.media_present[2]
                    && host
                        .observation
                        .retirement
                        .as_ref()
                        .is_none_or(|dto| dto.speaker_identity.as_ref() == Some(id))
            }
            SpeakerDisposition::Retired => false,
        };
        if !valid {
            self.lose_speaker(&mut state, id);
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        record.disposition = SpeakerDisposition::Retired;
        state.speakers.insert(id.clone(), record);
        state
            .owners
            .get_mut(&owner)
            .unwrap()
            .observation
            .media_present[2] = false;
    }
    pub(super) fn register_recorder(&self, owner: u64, generation: u64, witness: RecorderWitness) {
        self.register_recording(Some((owner, generation)), witness);
    }
    pub(super) fn register_host_recorder(&self, witness: RecorderWitness) {
        self.register_recording(None, witness);
    }
    fn register_recording(&self, qwen: Option<(u64, u64)>, witness: RecorderWitness) {
        use RecorderDisposition::*;
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let id = witness.identity();
        let initial = witness.snapshot();
        let owner = qwen.map_or(RecorderOwner::Host, |(id, _)| RecorderOwner::Qwen(id));
        let valid = qwen.is_none_or(|(owner, generation)| {
            generation != u64::MAX
                && state.owners.get(&owner).is_some_and(|r| {
                    r.observation.retirement.is_none() && r.observation.generation == generation
                })
                && state.witnesses.get(&owner).is_some_and(|w| {
                    let current = w.snapshot();
                    current.owner() == owner
                        && current.generation() == generation
                        && current.state() == ReadingRetirementState::OwnerAlive
                })
        }) && initial.outcome == RecorderOutcome::Starting
            && initial.release == RecorderRelease::Pending
            && !initial.data_gone
            && !initial.error_gone
            && !state.recorders.contains_key(&id)
            && !state.recorder_witnesses.contains_key(&id)
            && !state.recorders.values().any(|r| {
                r.owner == owner
                    && (matches!(r.disposition, Starting | Handling)
                        || (owner == RecorderOwner::Host && r.disposition == Active))
            });
        if !valid {
            self.lose_recorder(&mut state, &id);
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        let generation = qwen.map_or(state.epoch, |(_, g)| g);
        state.recorders.insert(
            id.clone(),
            RecorderRecord {
                owner,
                start_generation: generation,
                disposition: Starting,
                release: initial.release,
                outcome: initial.outcome,
                data_gone: false,
                error_gone: false,
                collected: false,
                quiesced: false,
                lost: false,
            },
        );
        state.recorder_witnesses.insert(id, witness);
    }
    fn lose_recorder(&self, state: &mut RuntimeEvidenceState, id: &RecorderIdentity) {
        self.mark_lost();
        if let Some(r) = state.recorders.get_mut(id) {
            r.lost = true;
            r.quiesced = false;
        }
    }
    pub(super) fn note_recorder(
        &self,
        owner: u64,
        id: &RecorderIdentity,
        next: RecorderDisposition,
    ) {
        self.note_recording(RecorderOwner::Qwen(owner), id, next);
    }
    pub(super) fn note_host_recorder(&self, id: &RecorderIdentity, next: RecorderDisposition) {
        self.note_recording(RecorderOwner::Host, id, next);
    }
    fn note_recording(
        &self,
        owner: RecorderOwner,
        id: &RecorderIdentity,
        next: RecorderDisposition,
    ) {
        use RecorderDisposition::*;
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let Some(record) = state.recorders.get(id) else {
            self.lose_recorder(&mut state, id);
            return;
        };
        let mut r = record.observe(id, state.recorder_witnesses.get(id));
        if r.owner != owner || r.lost {
            self.lose_recorder(&mut state, id);
            return;
        }
        if r.disposition == next && matches!(next, Adopted | Discarded) {
            return;
        }
        let allowed = match owner {
            RecorderOwner::Host => r.start_generation <= state.epoch,
            RecorderOwner::Qwen(id_owner) => state.owners.get(&id_owner).is_some_and(|host| {
                host.observation.retirement.as_ref().is_none_or(|dto| {
                    dto.recorder_identity.as_ref() == Some(id)
                        && matches!(next, Handling | Discarded)
                })
            }),
        };
        let valid = match (r.disposition, next, r.outcome) {
            (Starting, Active, RecorderOutcome::Open) => {
                r.release == RecorderRelease::Pending
                    && !state.recorders.values().any(|other| {
                        other.owner == owner && matches!(other.disposition, Active | Handling)
                    })
            }
            (Starting, Discarded, RecorderOutcome::StartFailed)
            | (Active, Handling, RecorderOutcome::Open)
            | (Handling, Adopted, RecorderOutcome::Captured)
            | (Handling, Discarded, RecorderOutcome::Dropped | RecorderOutcome::Failed) => true,
            _ => false,
        };
        if !allowed || !valid {
            self.lose_recorder(&mut state, id);
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        r.disposition = next;
        r.finalize();
        state.recorders.insert(id.clone(), r);
        let RecorderOwner::Qwen(owner) = owner else {
            return;
        };
        let present = state
            .recorders
            .values()
            .any(|r| r.owner == RecorderOwner::Qwen(owner) && r.disposition == Active);
        state
            .owners
            .get_mut(&owner)
            .unwrap()
            .observation
            .media_present[0] = present;
    }
    pub(super) fn register_audio_load(
        &self,
        owner: u64,
        generation: u64,
        witness: AudioLoadWitness,
    ) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let id = witness.identity();
        let valid = state.owners.get(&owner).is_some_and(|r| {
            r.observation.retirement.is_none() && r.observation.generation == generation
        }) && generation != u64::MAX
            && !state.audio_loads.contains_key(&id)
            && !state
                .audio_loads
                .values()
                .any(|r| r.owner == owner && r.disposition == AudioLoadDisposition::Awaiting);
        if !valid {
            self.mark_lost();
            if let Some(r) = state.audio_loads.get_mut(&id) {
                r.lost = true;
                r.quiesced = false;
            }
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        let initial = witness.snapshot();
        state.audio_loads.insert(
            id.clone(),
            AudioLoadRecord {
                owner,
                start_generation: generation,
                disposition: AudioLoadDisposition::Awaiting,
                thread_state: AudioLoadThreadState::Running,
                quiesced: false,
                decoder_stop_unobserved: false,
                witness: Some(witness.clone()),
                receiver_state: initial.receiver_state(),
                cancel_requested: initial.cancel_requested(),
                thread_collected: false,
                lost: false,
            },
        );
        state.audio_load_witnesses.insert(id, witness);
        state
            .owners
            .get_mut(&owner)
            .unwrap()
            .observation
            .media_present[1] = true;
    }
    pub(super) fn note_audio_load(
        &self,
        owner: u64,
        id: &AudioLoadIdentity,
        next: AudioLoadDisposition,
    ) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let Some(r) = state.audio_loads.get(id) else {
            self.mark_lost();
            return;
        };
        let observed = r.observe();
        let receiver = observed.receiver_state;
        let valid = r.owner == owner
            && (r.disposition == next
                || matches!(
                    (r.disposition, next),
                    (
                        AudioLoadDisposition::Awaiting,
                        AudioLoadDisposition::Handling | AudioLoadDisposition::Discarded
                    ) | (
                        AudioLoadDisposition::Handling,
                        AudioLoadDisposition::Adopted | AudioLoadDisposition::Discarded
                    )
                ))
            && (!next.terminal() || next.accepts_receiver(receiver));
        if !valid {
            self.mark_lost();
            let r = state.audio_loads.get_mut(id).unwrap();
            r.lost = true;
            r.quiesced = false;
            return;
        }
        if r.disposition == next {
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        let r = state.audio_loads.get_mut(id).unwrap();
        r.disposition = next;
        r.receiver_state = receiver;
        r.cancel_requested = observed.cancel_requested;
        r.finalize();
        // Only actual Awaiting jobs contribute to present. A late old event cannot
        // clear a newer job belonging to the same owner.
        let present = state
            .audio_loads
            .values()
            .any(|r| r.owner == owner && r.disposition == AudioLoadDisposition::Awaiting);
        if let Some(r) = state.owners.get_mut(&owner) {
            r.observation.media_present[1] = present;
        }
    }
    pub(super) fn note_audio_start_failed(&self, owner: u64) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        if !state
            .owners
            .get(&owner)
            .is_some_and(|r| r.observation.retirement.is_none())
        {
            self.mark_lost();
            return;
        }
        self.advance(&mut state);
    }
    fn advance(&self, state: &mut RuntimeEvidenceState) -> bool {
        let Some(next) = state.epoch.checked_add(1) else {
            self.mark_lost();
            return false;
        };
        state.epoch = next;
        self.last_epoch.set(next);
        true
    }
    pub(super) fn register_qwen(
        &self,
        snapshot: &ReadingRuntimeSnapshot,
        witness: ReadingRuntimeWitness,
    ) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let stopped = witness.snapshot();
        if state.owners.contains_key(&snapshot.owner())
            || stopped.owner() != snapshot.owner()
            || stopped.generation() != snapshot.generation()
            || stopped.state() != ReadingRetirementState::OwnerAlive
            || snapshot.generation() != 1
            || snapshot.serial() != 0
            || snapshot.phase() != ReadingPhase::Input
            || snapshot.worker_present()
            || snapshot.reaper_count() != 0
            || snapshot.has_audio()
            || snapshot.has_prepared()
            || snapshot.has_result()
            || snapshot.has_settings_draft()
        {
            self.mark_lost();
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        state.owners.insert(
            snapshot.owner(),
            RuntimeOwnerRecord {
                observation: RuntimeOwnerSnapshot {
                    generation: snapshot.generation(),
                    lifecycle: RuntimeOwnerState::Live,
                    adoption_revoked: false,
                    retirement: None,
                    runtime_shutdown_unobserved: false,
                    media_owner_lost: [false; 3],
                    media_present: [false; 3],
                    runtime_created: false,
                    runtime_identity: None,
                    runtime_stopped: false,
                    task_state: ReadingRetirementState::OwnerAlive,
                },
            },
        );
        // Both maps change under this same mutable borrow; no separate count or
        // completion index can drift from the actual retained witness owners.
        state.witnesses.insert(snapshot.owner(), witness);
    }
    pub(super) fn note_qwen_transition(&self, owner: u64, event: RuntimeTransition) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        if let RuntimeTransition::SpeakerStarted(id) = &event {
            self.activate_speaker(&mut state, owner, id);
            return;
        }
        let Some(record) = state.owners.get(&owner) else {
            self.mark_lost();
            return;
        };
        // The initial DTO stays frozen even when a still-live, invalidated
        // controller collects a reaper or receives another explicit cancel.
        if record.observation.adoption_revoked {
            self.mark_lost();
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        let Some(snapshot) = state
            .witnesses
            .get(&owner)
            .map(|witness| witness.snapshot())
        else {
            self.mark_lost();
            return;
        };
        if snapshot.owner() != owner || snapshot.generation() == u64::MAX {
            self.mark_lost();
        }
        let duplicate_key = match &event {
            RuntimeTransition::RuntimeStarted(id) => state
                .owners
                .values()
                .any(|r| r.observation.runtime_identity.as_ref() == Some(id)),
            _ => false,
        };
        let record = state.owners.get_mut(&owner).expect("owner checked above");
        record.observation.generation = snapshot.generation();
        match event {
            RuntimeTransition::RuntimeStarted(id) => {
                let saved = &mut record.observation;
                if saved.runtime_created
                    || saved.retirement.is_some()
                    || duplicate_key
                    || id.native.is_none()
                    || snapshot.state() != ReadingRetirementState::OwnerAlive
                {
                    saved.runtime_shutdown_unobserved = true;
                } else {
                    saved.runtime_identity = Some(id);
                }
                saved.runtime_created = true;
            }
            RuntimeTransition::RuntimeCreated => {
                record.observation.runtime_created = true;
                record.observation.runtime_shutdown_unobserved = true;
            }
            RuntimeTransition::MediaOwnerChanged {
                kind,
                present,
                lost,
            } => {
                let index = kind.index();
                record.observation.media_present[index] = present;
                record.observation.media_owner_lost[index] |=
                    lost || (present && record.observation.retirement.is_some());
            }
            _ => {}
        }
    }
    pub(super) fn runtime_release_failed(&self, owner: u64) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        if let Some(record) = state.owners.get_mut(&owner) {
            if !record.observation.runtime_shutdown_unobserved {
                record.observation.runtime_shutdown_unobserved = true;
                self.advance(&mut state);
            }
        } else {
            self.mark_lost();
        }
    }
    pub(super) fn retire_runtime(
        &self,
        owner: u64,
        id: &RuntimeIdentity,
        handle: std::thread::JoinHandle<()>,
    ) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let valid = state.owners.get(&owner).is_some_and(|record| {
            let saved = &record.observation;
            saved.runtime_created
                && !saved.runtime_stopped
                && saved.runtime_identity.as_ref() == Some(id)
                && saved.retirement.as_ref().is_some_and(|first| {
                    first.runtime_present && first.runtime_identity.as_ref() == Some(id)
                })
        }) && !state.runtime_releases.contains_key(&owner);
        if !valid {
            drop(state);
            self.runtime_release_failed(owner);
            return;
        }
        if self.advance(&mut state) {
            state.runtime_releases.insert(owner, (id.clone(), handle));
        }
    }
    pub(super) fn retire_qwen(
        &self,
        observation: &QwenRetirementObservation,
    ) -> RetirementRecordOutcome {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        };
        let owner = observation.controller.owner();
        let Some(record) = state.owners.get(&owner) else {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        };
        if let Some(first) = record.observation.retirement.as_ref() {
            if first == observation {
                return RetirementRecordOutcome::AlreadyRecorded;
            }
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        }
        if observation.explicit_discard
            && !state.witnesses.get(&owner).is_some_and(|w| {
                let live = w.snapshot();
                live.owner() == owner
                    && live.generation() == observation.controller.generation()
                    && live.state() == ReadingRetirementState::OwnerAlive
            })
        {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        }
        if observation.controller.generation() == u64::MAX
            || observation.controller.serial() == u64::MAX
            || !self.advance(&mut state)
        {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        }
        let active: Vec<_> = state
            .audio_loads
            .iter()
            .filter(|(_, r)| {
                r.owner == owner
                    && matches!(
                        r.disposition,
                        AudioLoadDisposition::Awaiting | AudioLoadDisposition::Handling
                    )
            })
            .collect();
        let present = state.owners[&owner].observation.media_present[1];
        let tracked = match observation.audio_load_identity.as_ref() {
            Some(id) => {
                observation.audio_job_present
                    && present
                    && active.len() == 1
                    && active[0].0 == id
                    && active[0].1.disposition == AudioLoadDisposition::Awaiting
            }
            None => !observation.audio_job_present && !present && active.is_empty(),
        };
        let recording_tracked = recorder_matches(
            &state.recorders,
            RecorderOwner::Qwen(owner),
            state.owners[&owner].observation.media_present[0],
            observation.recorder_present,
            observation.recorder_identity.as_ref(),
        ) && observation.recorder_identity.as_ref().is_none_or(|id| {
            state.recorder_witnesses.get(id).is_some_and(|w| {
                let live = w.snapshot();
                &w.identity() == id
                    && live.outcome == RecorderOutcome::Open
                    && live.release == RecorderRelease::Pending
            })
        });
        let playback_tracked = speaker_matches(
            &state.speakers,
            owner,
            state.owners[&owner].observation.media_present[2],
            observation.speaker_present,
            observation.speaker_identity.as_ref(),
        ) && observation.speaker_identity.as_ref().is_none_or(|id| {
            state.speakers[id]
                .observe(id, state.speaker_witnesses.get(id))
                .active()
        });
        if !tracked || !recording_tracked || !playback_tracked {
            self.mark_lost();
        }
        let record = state.owners.get_mut(&owner).expect("owner checked above");
        let saved = &mut record.observation;
        saved.generation = observation.controller.generation();
        saved.lifecycle = RuntimeOwnerState::Retiring;
        saved.retirement = Some(observation.clone());
        saved.runtime_shutdown_unobserved |= saved.runtime_created != observation.runtime_present
            || observation.runtime_present != observation.runtime_identity.is_some()
            || saved.runtime_identity != observation.runtime_identity;
        saved.runtime_created |= observation.runtime_present;
        saved.media_owner_lost[0] |= !recording_tracked;
        saved.media_owner_lost[1] |= !tracked;
        saved.media_owner_lost[2] |= !playback_tracked;
        RetirementRecordOutcome::Recorded
    }
    pub(super) fn collect_finished(&self) {
        // A contended collection can retry: all witnesses are still retained.
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return;
        };
        let finished_workers: Vec<_> = state
            .host_workers
            .iter_mut()
            .filter_map(|(&id, worker)| match worker.collect() {
                Some(true) => Some(id),
                Some(false) => None,
                None => {
                    self.mark_lost();
                    None
                }
            })
            .collect();
        for id in finished_workers {
            if !self.advance(&mut state) || state.epoch == u64::MAX {
                self.mark_lost();
                return;
            }
            state.host_workers.remove(&id);
        }
        let finished_runtimes: Vec<_> = state
            .runtime_releases
            .iter()
            .filter_map(|(&owner, (_, handle))| handle.is_finished().then_some(owner))
            .collect();
        for owner in finished_runtimes {
            if !self.advance(&mut state) {
                return;
            }
            let (id, handle) = state
                .runtime_releases
                .remove(&owner)
                .expect("retained release");
            let joined = handle.join().is_ok();
            let Some(record) = state.owners.get_mut(&owner) else {
                self.mark_lost();
                continue;
            };
            let saved = &mut record.observation;
            if joined
                && !saved.runtime_shutdown_unobserved
                && !saved.runtime_stopped
                && saved.runtime_identity.as_ref() == Some(&id)
                && saved
                    .retirement
                    .as_ref()
                    .is_some_and(|first| first.runtime_identity.as_ref() == Some(&id))
            {
                saved.runtime_stopped = true;
            } else {
                saved.runtime_shutdown_unobserved = true;
            }
        }
        let released_players: Vec<_> = state
            .speaker_witnesses
            .iter()
            .filter_map(|(id, w)| {
                let Some(r) = state.speakers.get(id) else {
                    self.mark_lost();
                    return None;
                };
                let observed = r.observe(id, Some(w));
                if observed.lost {
                    self.mark_lost();
                }
                observed.released().then(|| (id.clone(), observed))
            })
            .collect();
        for (id, mut record) in released_players {
            if !self.advance(&mut state) || state.epoch == u64::MAX {
                self.mark_lost();
                return;
            }
            record.collected = true;
            record.quiesced = true;
            state.speakers.insert(id.clone(), record);
            state.speaker_witnesses.remove(&id);
        }
        // Scan only retained witnesses. A backend can have returned while
        // a callback still exists, or before the dialog adopts the result.
        let released: Vec<_> = state
            .recorder_witnesses
            .iter()
            .filter_map(|(id, witness)| {
                let Some(record) = state.recorders.get(id) else {
                    self.mark_lost();
                    return None;
                };
                let r = record.observe(id, Some(witness));
                if r.lost {
                    self.mark_lost();
                    return None;
                }
                r.released().then(|| (id.clone(), r))
            })
            .collect();
        for (id, mut record) in released {
            if !self.advance(&mut state) || state.epoch == u64::MAX {
                self.mark_lost();
                return;
            }
            record.collected = true;
            record.finalize();
            state.recorder_witnesses.remove(&id);
            state.recorders.insert(id, record);
        }
        let finished_loads: Vec<_> = state
            .audio_load_witnesses
            .iter()
            .filter_map(|(id, w)| {
                let snapshot = w.snapshot();
                if &w.identity() != id
                    || !state.audio_loads.get(id).is_some_and(|r| {
                        !r.thread_collected
                            && r.witness
                                .as_ref()
                                .is_some_and(|kept| &kept.identity() == id)
                    })
                {
                    self.mark_lost();
                    return None;
                }
                (snapshot.thread_state() == AudioLoadThreadState::Finished)
                    .then_some((id.clone(), snapshot))
            })
            .collect();
        for (id, snapshot) in finished_loads {
            if !self.advance(&mut state) {
                return;
            }
            let r = state.audio_loads.get_mut(&id).expect("registered load");
            r.thread_state = AudioLoadThreadState::Finished;
            r.thread_collected = true;
            // Freeze this load's decoder evidence before finalize may drop its witness.
            r.decoder_stop_unobserved |= snapshot.decoder_stopped() != Some(true);
            r.receiver_state = snapshot.receiver_state();
            r.cancel_requested = snapshot.cancel_requested();
            r.finalize();
            state.audio_load_witnesses.remove(&id);
        }
        let finished: Vec<_> = state
            .witnesses
            .iter()
            .filter_map(|(owner, retained)| {
                let witness = retained.snapshot();
                (witness.state() == ReadingRetirementState::TasksFinished)
                    .then_some((*owner, witness))
            })
            .collect();
        for (owner, witness) in finished {
            let Some(record) = state.owners.get(&owner) else {
                self.mark_lost();
                continue;
            };
            let Some(retirement) = record.observation.retirement.as_ref() else {
                self.mark_lost();
                continue;
            };
            if witness.owner() != owner
                || witness.generation() <= retirement.controller.generation()
                || witness.generation() == u64::MAX
            {
                self.mark_lost();
                continue;
            }
            if !self.advance(&mut state) {
                return;
            }
            let release_pending = state.runtime_releases.contains_key(&owner);
            let record = state.owners.get_mut(&owner).expect("retained owner");
            let saved = &mut record.observation;
            saved.adoption_revoked = true;
            saved.generation = witness.generation();
            saved.task_state = ReadingRetirementState::TasksFinished;
            // A later handoff cannot repair missing custody at final owner retirement.
            saved.runtime_shutdown_unobserved |=
                saved.runtime_created && !saved.runtime_stopped && !release_pending;
            state.witnesses.remove(&owner);
        }
    }
    pub(super) fn snapshot(&self) -> RuntimeEvidenceSnapshot {
        let Ok(state) = self.state.try_borrow() else {
            return RuntimeEvidenceSnapshot {
                scope: self.scope.clone(),
                epoch: self.last_epoch.get(),
                coverage_lost: true,
                qwen_never_started: false,
                host_workers_pending: false,
                owners: BTreeMap::new(),
                speakers: HashMap::new(),
                recorders: HashMap::new(),
                audio_loads: HashMap::new(),
            };
        };
        let mut lost = self.coverage_lost.get() || state.epoch == u64::MAX;
        let mut speakers: HashMap<_, _> = state
            .speakers
            .iter()
            .map(|(id, record)| {
                let observed = record.observe(id, state.speaker_witnesses.get(id));
                lost |= observed.lost;
                (id.clone(), observed)
            })
            .collect();
        let mut recorders: HashMap<_, _> = state
            .recorders
            .iter()
            .map(|(id, r)| {
                let observed = r.observe(id, state.recorder_witnesses.get(id));
                lost |= observed.lost;
                (id.clone(), observed)
            })
            .collect();
        let mut owner_loads: HashMap<u64, (bool, bool)> = HashMap::new();
        let audio_loads: HashMap<_, _> = state
            .audio_loads
            .iter()
            .map(|(id, record)| {
                let mut observed = record.observe();
                observed.quiesced &= !lost;
                let (pending, unknown) = owner_loads.entry(observed.owner).or_default();
                *pending |= !observed.quiesced;
                *unknown |= observed.decoder_stop_unobserved
                    || observed.lost
                    || observed.thread_state == AudioLoadThreadState::Unknown;
                (id.clone(), observed)
            })
            .collect();
        let mut owners: BTreeMap<_, _> = state
            .owners
            .iter()
            .map(|(owner, record)| {
                let mut observed = record.observation.clone();
                if let Some(witness) = state.witnesses.get(owner) {
                    let snapshot = witness.snapshot();
                    observed.task_state = snapshot.state();
                    if snapshot.state() == ReadingRetirementState::Unknown
                        || snapshot.owner() != *owner
                    {
                        lost = true;
                    }
                } else if !observed.adoption_revoked {
                    lost = true;
                }
                if observed.runtime_shutdown_unobserved
                    || observed.media_owner_lost.iter().any(|lost| *lost)
                    || observed.task_state == ReadingRetirementState::Unknown
                    || observed
                        .retirement
                        .as_ref()
                        .is_some_and(|dto| dto.has_volatile_content() && !dto.explicit_discard)
                {
                    observed.lifecycle = RuntimeOwnerState::Unknown;
                } else if observed.adoption_revoked
                    && (!observed.runtime_created || observed.runtime_stopped)
                {
                    observed.lifecycle = RuntimeOwnerState::Quiesced;
                }
                if let Some(&(pending, unknown)) = owner_loads.get(owner) {
                    if unknown {
                        observed.lifecycle = RuntimeOwnerState::Unknown;
                    } else if pending && observed.lifecycle == RuntimeOwnerState::Quiesced {
                        observed.lifecycle = RuntimeOwnerState::Retiring;
                    }
                }
                (*owner, observed)
            })
            .collect();
        for recording in recorders.values_mut() {
            recording.quiesced &= !lost;
            if let RecorderOwner::Qwen(id) = recording.owner {
                if recording.quiesced {
                    continue;
                }
                if let Some(owner) = owners
                    .get_mut(&id)
                    .filter(|o| o.adoption_revoked && o.lifecycle != RuntimeOwnerState::Unknown)
                {
                    owner.lifecycle = if recording.lost {
                        RuntimeOwnerState::Unknown
                    } else {
                        RuntimeOwnerState::Retiring
                    };
                }
            }
        }
        for player in speakers.values_mut() {
            player.quiesced &= !lost;
            if !player.quiesced {
                if let Some(owner) = owners.get_mut(&player.owner).filter(|o| o.adoption_revoked) {
                    if player.failed() {
                        owner.lifecycle = RuntimeOwnerState::Unknown;
                    } else if owner.lifecycle != RuntimeOwnerState::Unknown {
                        owner.lifecycle = RuntimeOwnerState::Retiring;
                    }
                }
            }
        }
        RuntimeEvidenceSnapshot {
            scope: self.scope.clone(),
            epoch: state.epoch,
            coverage_lost: lost,
            qwen_never_started: state.owners.is_empty() && !lost,
            host_workers_pending: !state.host_workers.is_empty(),
            owners,
            speakers,
            recorders,
            audio_loads,
        }
    }
}
impl WordApp {
    pub(super) fn observe_restore_runtime(&self) -> RestoreRuntimeSnapshot {
        let mut snapshot = self.observe_restore_owners();
        if self.backup_restore.is_some() {
            snapshot.busy_reasons.push("Pending backup restore");
            if matches!(snapshot.decision, RestoreRuntimeDecision::Ready) {
                snapshot.decision = RestoreRuntimeDecision::Blocked;
            }
        }
        snapshot
    }

    fn observe_restore_owners(&self) -> RestoreRuntimeSnapshot {
        let evidence = self.restore_runtime_evidence.snapshot();
        let mut busy = Vec::new();
        let mut unsaved = Vec::new();
        let mut unknown = Vec::new();
        #[cfg(not(feature = "early-trial"))]
        let history = {
            let history = self.observe_history_jobs();
            if let Some(reason) = history.loss {
                unknown.push(reason);
            }
            if history.busy {
                busy.push("History job");
            }
            if history.unsaved {
                unsaved.push("Unsaved history");
            }
            history
        };
        let shared_speaker = self.speaker.restore_observation();
        if shared_speaker.lost {
            unknown.push("Shared playback or synthesis evidence is unavailable or lost");
        }
        if self
            .qwen_settings
            .as_ref()
            .is_some_and(|editor| !editor.runtime_evidence_matches(&self.restore_runtime_evidence))
        {
            unknown.push("Untracked Qwen settings editor");
        }
        for (present, reason) in [
            (
                self.restore_runtime_evidence
                    .history_playback_generation()
                    .is_some(),
                "History playback reserved",
            ),
            (
                evidence.host_workers_pending,
                "Host worker awaiting collection",
            ),
            (self.fetch_then_generate, "Generation after download"),
            (self.pending.is_some(), "Pending AI work"),
            (self.batch_running, "Batch work"),
            (self.session.is_some(), "Study session"),
            (self.recorder.is_some(), "Recording"),
            (self.chat_recording_id.is_some(), "Chat recording target"),
            (shared_speaker.active, "Shared playback or synthesis active"),
            (
                shared_speaker.retiring,
                "Shared playback or synthesis release pending",
            ),
            (self.settings_editor.preview_speech, "Speech preview"),
            (
                self.settings_editor.leave.is_some(),
                "Pending settings decision",
            ),
            (self.study_end_confirm, "Pending study end"),
            (
                self.recording_cancel_confirm,
                "Pending recording cancellation",
            ),
            (self.discard_audio_confirm, "Pending audio discard"),
            (
                self.discard_annotation_confirm,
                "Pending annotation discard",
            ),
            (self.exit_media_requested, "Pending media exit"),
            (
                self.pending_chat_file_send.is_some(),
                "Pending chat file send",
            ),
            (self.pending_chat_drop.is_some(), "Pending chat drop"),
            (self.pending_chat_delete.is_some(), "Pending chat deletion"),
            (self.pending_chat_rename.is_some(), "Pending chat rename"),
            (self.chat_media_open, "Chat media editor"),
            (self.chat_material_open, "Chat material editor"),
            (self.chat_context_open, "Chat context editor"),
            (self.pending_import.is_some(), "Pending import"),
            (self.pending_restore.is_some(), "Pending restore"),
            (self.qwen_settings.is_some(), "Qwen connection editor"),
            (self.media_preview.is_some(), "Media preview"),
            (self.file_preview.is_some(), "File preview"),
        ] {
            if present {
                busy.push(reason);
            }
        }
        for (present, reason) in [
            (self.unsaved_chat_audio.is_some(), "Unsaved chat audio"),
            (self.wav.is_some(), "Unsaved recording"),
            (
                self.annotation.frozen()
                    || !self.annotation.text.is_empty()
                    || self
                        .annotation
                        .strokes
                        .iter()
                        .any(|stroke| !stroke.is_empty()),
                "Unsaved annotation",
            ),
            (self.settings_changed(), "Unsaved settings"),
            (self.color_editor.is_some(), "Color editor draft"),
            (!self.answer.is_empty(), "Study answer"),
            (!self.draft_text.is_empty(), "Material draft"),
            (!self.ink.empty(), "Study ink"),
            (!self.material_base.is_empty(), "Material source"),
            (!self.provided_words.is_empty(), "Provided words"),
            (!self.replacement_phrase.is_empty(), "Replacement phrase"),
            (!self.replacement_meaning.is_empty(), "Replacement meaning"),
            (
                !self.replacement_conditions.is_empty(),
                "Replacement conditions",
            ),
        ] {
            if present {
                unsaved.push(reason);
            }
        }
        if evidence.coverage_lost {
            unknown.push("Qwen owner evidence is unavailable or lost");
        }
        for player in evidence.speakers.values() {
            if player.failed() {
                unknown.push("Qwen playback stop or release is unconfirmed");
            } else if !player.quiesced {
                busy.push("Qwen playback release pending");
            }
        }
        if !recorder_matches(
            &evidence.recorders,
            RecorderOwner::Host,
            self.recorder.is_some(),
            self.recorder.is_some(),
            self.recorder.as_ref().map(Recorder::identity).as_ref(),
        ) {
            unknown.push("Current recording has no matching host registration");
        }
        for recording in evidence.recorders.values() {
            if !recording.quiesced {
                busy.push("Recording release or adoption pending");
            }
            if recording.lost {
                unknown.push("Recording evidence is unavailable or lost");
            }
        }
        for load in evidence.audio_loads.values() {
            if !load.quiesced {
                busy.push("Audio load completion or adoption pending");
            }
            if load.decoder_stop_unobserved {
                unknown.push("Audio decoder stop is unobserved");
            }
            if load.lost || load.thread_state == AudioLoadThreadState::Unknown {
                unknown.push("Audio load evidence is unavailable or lost");
            }
        }
        let qwen = self
            .qwen_dialog
            .as_ref()
            .map(|dialog| dialog.restore_runtime_snapshot());
        let current_owner = qwen.as_ref().map(|snapshot| snapshot.controller.owner());
        for (owner, record) in &evidence.owners {
            if record.generation == u64::MAX {
                unknown.push("Qwen owner generation exhausted");
            }
            if record.lifecycle != RuntimeOwnerState::Quiesced || !record.adoption_revoked {
                busy.push("Qwen owner is not quiescent");
            } else if record.task_state != ReadingRetirementState::TasksFinished
                || record.retirement.is_none()
            {
                unknown.push("Qwen owner retirement is inconsistent");
            }
            if record.lifecycle == RuntimeOwnerState::Live && current_owner != Some(*owner) {
                unknown.push("Registered Qwen owner has no current dialog");
            }
            if record.runtime_shutdown_unobserved {
                unknown.push("Qwen runtime shutdown is unobserved");
            }
            if record.media_owner_lost.iter().any(|lost| *lost) {
                unknown.push("Qwen media owner stop is unobserved");
            }
            if record.task_state == ReadingRetirementState::Unknown {
                unknown.push("Qwen task custody is unobserved");
            }
            if record.lifecycle == RuntimeOwnerState::Unknown {
                unknown.push("Qwen owner termination or content disposition is unconfirmed");
            }
            if record.runtime_created
                && !record.runtime_stopped
                && !record.runtime_shutdown_unobserved
            {
                busy.push("Qwen runtime release pending");
            }
            if record.lifecycle == RuntimeOwnerState::Retiring && !record.adoption_revoked {
                busy.push("Qwen retirement awaits task completion and adoption revocation");
            }
            if let Some(dto) = record.retirement.as_ref() {
                if dto.has_volatile_content()
                    && !(dto.explicit_discard && record.lifecycle == RuntimeOwnerState::Quiesced)
                {
                    unsaved.push("Volatile Qwen content existed at retirement");
                }
            }
        }
        if let (Some(dialog), Some(snapshot)) = (self.qwen_dialog.as_ref(), qwen.as_ref()) {
            let controller = &snapshot.controller;
            busy.push("Qwen dialog open");
            if !evidence
                .owners
                .get(&controller.owner())
                .is_some_and(|record| {
                    snapshot.runtime_present == snapshot.runtime_identity.is_some()
                        && if record.retirement.is_some() && !snapshot.runtime_present {
                            true
                        } else {
                            record.runtime_created == snapshot.runtime_present
                                && record.runtime_identity == snapshot.runtime_identity
                        }
                })
            {
                unknown.push("Current Qwen runtime has no matching registration");
            }
            if !dialog.runtime_evidence_matches(&self.restore_runtime_evidence)
                || !evidence.owners.contains_key(&controller.owner())
            {
                unknown.push("Current Qwen dialog is not registered in this host scope");
            }
            if controller.generation() == u64::MAX
                || controller.serial() == u64::MAX
                || ((controller.phase() == ReadingPhase::Running) != controller.worker_present())
            {
                unknown.push("Qwen controller state is inconsistent or exhausted");
            }
            if evidence
                .owners
                .get(&controller.owner())
                .is_some_and(|record| {
                    record.retirement.is_none() && record.generation != controller.generation()
                })
            {
                unknown.push("Current Qwen generation has no matching transition record");
            }
            if !evidence
                .owners
                .get(&controller.owner())
                .is_some_and(|owner| {
                    recorder_matches(
                        &evidence.recorders,
                        RecorderOwner::Qwen(controller.owner()),
                        owner.media_present[0],
                        snapshot.recorder_present,
                        snapshot.recorder_identity.as_ref(),
                    )
                })
            {
                unknown.push("Current Qwen recording has no matching registration");
            }
            let active_loads: Vec<_> = evidence
                .audio_loads
                .iter()
                .filter(|(_, r)| {
                    r.owner == controller.owner()
                        && matches!(
                            r.disposition,
                            AudioLoadDisposition::Awaiting | AudioLoadDisposition::Handling
                        )
                })
                .collect();
            let load_matches = match snapshot.audio_load_identity.as_ref() {
                Some(id) => {
                    snapshot.audio_job_present && active_loads.len() == 1 && active_loads[0].0 == id
                }
                None => !snapshot.audio_job_present && active_loads.is_empty(),
            };
            if !load_matches {
                unknown.push("Current Qwen audio load has no matching registration");
            }
            if controller.worker_present() {
                busy.push(if controller.worker_finished() == Some(true) {
                    "Qwen result awaits adoption"
                } else {
                    "Qwen task is active"
                });
            }
            if controller.unfinished_reapers() > 0 {
                busy.push("Qwen task stopping is unconfirmed");
            }
            if snapshot.recorder_present {
                busy.push("Qwen recording");
            }
            if snapshot.audio_job_present {
                busy.push("Qwen audio decoding");
            }
            if !evidence
                .owners
                .get(&controller.owner())
                .is_some_and(|owner| {
                    speaker_matches(
                        &evidence.speakers,
                        controller.owner(),
                        owner.media_present[2],
                        snapshot.speaker_present,
                        snapshot.speaker_identity.as_ref(),
                    )
                })
            {
                unknown.push("Current Qwen playback has no matching registration");
            }
            if controller.has_audio()
                || controller.has_prepared()
                || controller.has_result()
                || controller.has_settings_draft()
                || snapshot.has_raw_audio
                || snapshot.has_sent_preview
            {
                unsaved.push("Volatile Qwen content");
            }
        }
        let decision = if !unknown.is_empty() {
            RestoreRuntimeDecision::Unknown
        } else if !busy.is_empty() || !unsaved.is_empty() {
            RestoreRuntimeDecision::Blocked
        } else {
            RestoreRuntimeDecision::Ready
        };
        RestoreRuntimeSnapshot {
            decision,
            shared_speaker,
            busy_reasons: busy,
            unknown_reasons: unknown,
            unsaved_reasons: unsaved,
            evidence,
            qwen,
            progress_drafts_in_preservation_scope: true,
            #[cfg(not(feature = "early-trial"))]
            history,
        }
    }
}

// This is the only path from a selected backup to the synchronous writer.
// Retain the first failure until dismissal, even when an owner becomes idle again.
pub(super) struct RestoreReservation {
    prepared: backup::Prepared,
    stamp: RestoreRuntimeSnapshot,
    invalid: std::cell::OnceCell<String>,
}

const RESTORE_CHANGED: &str = "確認中に処理の状態が変わった。";
const BACKUP_EXCLUSIONS: &str = "未保存の音声原本・評価結果、進行中の処理そのもの、実行記録、認証情報、処理待ちの語彙一覧は含まれない。";

impl RestoreRuntimeSnapshot {
    fn same_history(&self, other: &Self) -> bool {
        #[cfg(not(feature = "early-trial"))]
        {
            self.history == other.history
        }
        #[cfg(feature = "early-trial")]
        {
            let _ = other;
            true
        }
    }

    fn require_ready(&self) -> Result<(), String> {
        if matches!(self.decision(), RestoreRuntimeDecision::Ready) {
            return Ok(());
        }
        let mut reasons = Vec::new();
        if !self.unknown_reasons.is_empty() {
            reasons.push(
                "処理の終了を確認できない。未保存の内容を保全し、アプリを再起動してください。",
            );
        }
        for &reason in self.unsaved_reasons.iter().chain(&self.busy_reasons) {
            let action = match reason {
                "History job" | "Unsaved history" => "音声履歴の処理と未保存の内容を確認してください。",
                "Unsaved settings" => "未保存の設定がある。変更を残すには設定の「保存」を、変更を取り消すには「キャンセル」を選んでください。",
                "Color editor draft" => "配色の保存かキャンセルを終えてください。",
                "Unsaved chat audio" | "Unsaved recording" => "未保存の録音を確認してください。",
                "Unsaved annotation" => "会話の手書き注釈を確認してください。",
                "Study answer" | "Study ink" | "Study session" | "Pending study end" => "回答と筆跡を確認し、学習を終了してください。",
                "Material draft" | "Material source" | "Provided words" | "Replacement phrase" | "Replacement meaning" | "Replacement conditions" => "教材・語彙の編集中の入力を確認し、編集を終えてください。",
                "Pending settings decision" => "設定の変更を保存するか取り消すか選んでください。",
                "Shared playback or synthesis active" | "Shared playback or synthesis release pending" | "Speech preview" => "読み上げを閉じ、再生処理の終了を待ってください。",
                "Recording" | "Chat recording target" | "Recording release or adoption pending" | "Pending recording cancellation" | "Pending audio discard" => "録音を終了し、録音内容を確認してください。",
                "Chat media editor" | "Chat material editor" | "Chat context editor" | "Pending chat file send" | "Pending chat drop" | "Pending chat deletion" | "Pending chat rename" | "Pending media exit" | "Pending annotation discard" => "会話の添付・編集・確認を終えてください。",
                "Media preview" | "File preview" => "プレビューを閉じてください。",
                "Pending import" | "Pending restore" | "Pending backup restore" => "先に開いた取り込み・復元の確認を終えてください。",
                "Qwen connection editor" => "音声評価の接続設定を閉じてください。",
                "Volatile Qwen content" | "Volatile Qwen content existed at retirement" => "音声評価の未保存内容を確認してください。",
                s if s.starts_with("Qwen") || s.starts_with("Audio load") => "音声評価を閉じ、処理の終了を待ってください。",
                _ => "教材作成・通信などの処理が終わるまで待ってください。",
            };
            if !reasons.contains(&action) {
                reasons.push(action);
            }
        }
        Err(format!("復元できない。{}", reasons.join("\n")))
    }
}

fn omissions_text(omissions: &backup::BackupOmissions) -> String {
    let runtime = match &omissions.runtime {
        backup::RuntimeObservation::NotObserved {} => "進行中・未保存の件数は未確認。".to_owned(),
        backup::RuntimeObservation::Observed {
            unsaved_originals, unsaved_results, active_analysis, active_advice,
        } => format!(
            "未保存の原音 {unsaved_originals} 件、未保存の結果 {unsaved_results} 件、解析中 {active_analysis} 件、助言処理中 {active_advice} 件。"
        ),
    };
    let recovery = match &omissions.recovery {
        backup::RecoveryObservation::NotObserved {} => "復旧候補は未確認。".to_owned(),
        backup::RecoveryObservation::Observed {
            coverage,
            items,
            diagnostics,
        } => {
            let range = match coverage {
                backup::RecoveryCoverage::Complete => "全件確認",
                backup::RecoveryCoverage::Partial => "一部のみ確認",
            };
            format!(
                "復旧候補 {} 件、診断 {} 件（{range}）。復旧用データは含まれない。",
                items.len(),
                diagnostics.len()
            )
        }
    };
    format!("バックアップ作成時の未収録範囲\n{runtime}\n{recovery}")
}

impl WordApp {
    pub(super) fn export_backup_to(&self, dest: &std::path::Path) -> Result<String, String> {
        self.ensure_progress_writer_available()?;
        let storage = self.storage.as_ref().ok_or("保存先がありません。")?;
        #[cfg(feature = "early-trial")]
        let coverage = {
            backup::export(&storage.dir, dest, &self.deck, &self.progress)?;
            "試用版のバックアップに音声履歴は含まれない。".to_owned()
        };
        #[cfg(not(feature = "early-trial"))]
        let coverage = {
            let report = backup::export_v2(storage, dest, &self.deck, &self.progress)?;
            format!(
                "音声履歴は保存済みの分だけを収録した。\n{}",
                omissions_text(&report.omissions)
            )
        };
        Ok(format!(
            "バックアップを作成した。\n{coverage}\n{BACKUP_EXCLUSIONS}\n{}",
            dest.display()
        ))
    }

    pub(super) fn prepare_restore_from(&mut self, path: PathBuf) -> Result<(), String> {
        self.ensure_progress_writer_available()?;
        let prepared = backup::prepare(path)?;
        #[cfg(not(feature = "early-trial"))]
        let prepared = prepared.preview(
            self.storage.as_ref().ok_or("保存先がありません。")?,
            &self.progress,
        )?;
        self.reserve_restore(prepared)
    }

    fn validate_restore_candidate(&self, prepared: &backup::Prepared) -> Result<(), String> {
        if self.storage.is_none() {
            return Err("保存先がありません。".into());
        }
        #[cfg(feature = "early-trial")]
        if !prepared.is_legacy()
            || prepared.restore_summary().is_some()
            || prepared.progress.audio_history.is_some()
            || self.progress.audio_history.is_some()
        {
            return Err("試用版では音声履歴のない旧形式のバックアップだけを、音声履歴のない環境に復元できる。".into());
        }
        #[cfg(not(feature = "early-trial"))]
        if prepared.restore_summary().is_none() {
            return Err("復元前に差分と容量を確認してください。".into());
        }
        Ok(())
    }

    pub(super) fn reserve_restore(&mut self, prepared: backup::Prepared) -> Result<(), String> {
        let mut stamp = self.observe_restore_runtime();
        stamp.require_ready()?;
        self.validate_restore_candidate(&prepared)?;
        #[cfg(feature = "early-trial")]
        if self
            .storage
            .as_ref()
            .ok_or("保存先がありません。")?
            .read_progress()?
            .audio_history
            .is_some()
        {
            return Err("保存先に音声履歴があるため、試用版では復元できない。".into());
        }
        // Exactly our own opening transition may intervene.
        stamp.evidence.epoch = stamp.evidence.epoch.checked_add(1).ok_or(RESTORE_CHANGED)?;
        self.restore_runtime_evidence.host_transition();
        let actual = self.observe_restore_runtime();
        if !stamp.same_ready_state(&actual) {
            return Err(RESTORE_CHANGED.into());
        }
        self.backup_preview_error = None;
        self.backup_restore = Some(RestoreReservation {
            prepared,
            stamp: actual,
            invalid: std::cell::OnceCell::new(),
        });
        Ok(())
    }

    pub(super) fn recheck_reserved_restore(&self) -> Result<(), String> {
        let reservation = self
            .backup_restore
            .as_ref()
            .ok_or("復元対象がありません。")?;
        if let Some(reason) = reservation.invalid.get() {
            return Err(reason.clone());
        }
        // Only the reservation held by this app may ignore its own occupancy.
        let actual = self.observe_restore_owners();
        let result = actual
            .require_ready()
            .and_then(|()| self.validate_restore_candidate(&reservation.prepared))
            .and_then(|()| {
                reservation
                    .stamp
                    .same_ready_state(&actual)
                    .then_some(())
                    .ok_or_else(|| RESTORE_CHANGED.to_owned())
            });
        if let Err(reason) = result {
            let reason =
                format!("{reason}\n再確認にはキャンセルしてバックアップを選び直してください。");
            return Err(reservation.invalid.get_or_init(|| reason).clone());
        }
        Ok(())
    }

    pub(super) fn backup_controls(&mut self, ui: &mut egui::Ui, idle: bool) {
        ui.separator();
        ui.strong("教材・学習記録・録音・筆跡をまとめて退避");
        ui.small("原本は添付から外したものも含む。");
        #[cfg(not(feature = "early-trial"))]
        ui.small("音声履歴は保存済みの分だけを収録する。");
        ui.small(BACKUP_EXCLUSIONS);
        if ui
            .add_enabled(
                idle && self.color_editor.is_none(),
                controls::Button::new("媒体を含めてバックアップ").wrap(),
            )
            .clicked()
        {
            if let Some(parent) = rfd::FileDialog::new().pick_folder() {
                let dest = parent.join(format!(
                    "WordWeave5-backup-{}",
                    chrono::Utc::now().timestamp_millis()
                ));
                self.notify_result(self.export_backup_to(&dest).map_err(|e| {
                    format!(
                        "バックアップ未完了。完了マーカーのないフォルダーは復元に使用しない：{e}"
                    )
                }));
                self.notification_open = true;
            }
        }
        let status = self
            .observe_restore_runtime()
            .require_ready()
            .and_then(|()| {
                self.storage
                    .as_ref()
                    .map(|_| ())
                    .ok_or_else(|| "保存先がありません。".to_owned())
            });
        if ui
            .add_enabled(
                idle && status.is_ok(),
                controls::Button::new("媒体付きバックアップを復元").wrap(),
            )
            .clicked()
        {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                if let Err(error) = self.prepare_restore_from(path) {
                    self.backup_preview_error = Some(error);
                }
            }
        }
        if let Err(reason) = status {
            ui.add(egui::Label::new(reason).wrap());
        }
    }

    pub(super) fn backup_confirmation_open(&self) -> bool {
        self.backup_restore.is_some() || self.backup_preview_error.is_some()
    }

    pub(super) fn cancel_backup_confirmation(&mut self) {
        self.backup_preview_error = None;
        if self.backup_restore.take().is_some() {
            self.restore_runtime_evidence.host_transition();
        }
    }

    pub(super) fn backup_confirmation(&mut self, ctx: &egui::Context) {
        if !self.backup_confirmation_open() {
            return;
        }
        let error = self
            .backup_preview_error
            .clone()
            .or_else(|| self.recheck_reserved_restore().err());
        let mut cancel = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            cancel = true;
        }
        let mut commit = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.push_id("backup-confirmation", |ui| {
                // Lay out both actions before the scrollable body, including wrapped text.
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    let dismiss = ui.ww_button("キャンセル");
                    let restore = ui.add_enabled(
                        error.is_none(),
                        controls::Button::new("内容を確認して復元する").wrap(),
                    );
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("backup-confirm-actions"),
                            (restore.rect, dismiss.rect),
                        );
                        data.insert_temp(
                            egui::Id::new("backup-confirm-action-ids"),
                            (restore.id, dismiss.id),
                        );
                    });
                    commit = restore.clicked();
                    cancel |= dismiss.clicked();
                    ui.separator();
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        let epoch = self.backup_restore.as_ref().map(|r| r.stamp.evidence.epoch);
                        egui::ScrollArea::vertical()
                            .id_salt(("backup-restore-body", epoch, error.is_some()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.heading("媒体付きバックアップの復元を確認");
                                if let Some(error) = &error {
                                    ui.strong("この状態では復元できない。");
                                    ui.add(egui::Label::new(error.as_str()).wrap());
                                } else if let Some(reservation) = &self.backup_restore {
                                    restore_details(ui, &reservation.prepared);
                                }
                            });
                    });
                });
            });
        });
        if cancel {
            self.cancel_backup_confirmation();
            ctx.request_repaint();
        } else if commit && error.is_none() {
            self.apply_reserved_restore();
            ctx.request_repaint();
        }
    }

    fn apply_reserved_restore(&mut self) {
        // No polling, saving, callbacks or other UI work between recheck and restore.
        if self.recheck_reserved_restore().is_err() {
            return;
        }
        let reservation = self.backup_restore.take().expect("rechecked reservation");
        let storage = self.storage.as_ref().expect("rechecked storage");
        #[cfg(test)]
        bu_tests::observe_restore_call();
        #[cfg(feature = "early-trial")]
        let result = reservation
            .prepared
            .restore_trial_v1(storage, &self.progress);
        #[cfg(not(feature = "early-trial"))]
        let result = reservation.prepared.restore(storage, &self.progress);
        self.restore_runtime_evidence.host_transition();
        match result {
            Ok((deck, progress)) => {
                self.deck = deck;
                self.progress = progress;
                #[cfg(not(feature = "early-trial"))]
                {
                    self.invalidate_history_playback_display();
                    self.history_jobs.restored();
                }
                self.dirty = false;
                self.fatal = None;
                self.reset_chat_view_after_restore();
                self.message = "媒体を含む教材・学習記録を復元した。".into();
            }
            Err(e) => {
                if wordweave5::commit::pending(&storage.dir) {
                    self.fatal = Some("復元の保存が途中で停止した。再起動で復旧する。".into());
                }
                self.notify_error(e);
            }
        }
    }
}

fn restore_details(ui: &mut egui::Ui, prepared: &backup::Prepared) {
    ui.label(format!(
        "教材 {} 件・会話 {} 件・原本 {} ファイルで、現在の教材と学習記録を置き換える。",
        prepared.deck.len(),
        prepared.progress.chats.len(),
        prepared.media_count()
    ));
    if prepared.is_legacy() {
        ui.label("音声履歴は含まれない。現在の音声履歴は保持する。");
    }
    if let Some(summary) = prepared.restore_summary() {
        ui.separator();
        ui.strong("保存先の教材との差分");
        ui.label(format!("教材の追加 {} 件", summary.added_ids().len()));
        ui.label(format!("教材の変更 {} 件", summary.changed_ids().len()));
        ui.label(format!("教材の削除 {} 件", summary.removed_ids().len()));
        ui.separator();
        ui.strong("音声履歴と必要容量");
        ui.label(format!(
            "音声履歴の追加 {} 件",
            summary.history_added().len()
        ));
        ui.label(format!(
            "音声履歴の重複 {} 件",
            summary.history_duplicates().len()
        ));
        ui.label(format!(
            "復元後の音声履歴 {} 件",
            summary.history_next_count()
        ));
        ui.label(format!("うちゴミ箱 {} 件", summary.history_trash_count()));
        ui.label(format!(
            "音声履歴の追加容量 {} bytes",
            summary.history_quota().added_object_bytes
        ));
        ui.label(format!(
            "必要な空き容量の上限 {} bytes",
            summary.disk_upper_bytes()
        ));
        if let Some(omissions) = summary.omissions() {
            ui.label(
                "現在とバックアップの音声履歴は全版を保持し、同一の履歴は重複して登録しない。",
            );
            ui.separator();
            ui.label(omissions_text(omissions));
        }
    }
    ui.label(BACKUP_EXCLUSIONS);
    ui.separator();
    ui.strong("現在のデータの退避");
    ui.label("復元前の教材・学習記録と学習記録内の未保存の会話・日本語・教材の下書きを backups に退避する。現在の媒体原本は削除しない。処理の再開や外部への送信は行わない。");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::harness_tests::fixture;

    #[test]
    fn feedback_ui_palette_blocks_media_restore_confirmation_and_pending_restore_blocks_editor() {
        let (_ctx, mut app, root) = fixture();
        let source = app.storage.as_ref().unwrap().dir.clone();
        let destination = root.join("palette-media-restore");
        backup::export(&source, &destination, &app.deck, &app.progress).unwrap();
        let before = serde_json::to_value(&app.progress).unwrap();
        let disk_before =
            serde_json::to_value(app.storage.as_ref().unwrap().load().unwrap()).unwrap();
        let deck_before = model::deck_text(&app.deck);
        app.begin_color_editor();
        app.color_editor.as_mut().unwrap().draft.page = wordweave5::store::TintChoice {
            rgb: [0, 0, 255],
            depth: 100,
        };
        assert!(app.prepare_restore_from(destination.clone()).is_err());
        assert!(
            app.backup_restore.is_none(),
            "color draft prevents reservation"
        );
        assert!(app.color_editor.is_some(), "preview must remain open");
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), before);
        assert_eq!(model::deck_text(&app.deck), deck_before);
        assert_eq!(
            serde_json::to_value(app.storage.as_ref().unwrap().load().unwrap()).unwrap(),
            disk_before
        );
        app.cancel_color_editor();
        app.prepare_restore_from(destination.clone()).unwrap();
        app.begin_color_editor();
        assert!(
            app.color_editor.is_none(),
            "pending media restore requires an explicit decision first"
        );
        assert!(app.backup_restore.is_some());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn confirm(ctx: &egui::Context, app: &mut WordApp, accept: bool) {
        let mut draw = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1150.0, 950.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.backup_confirmation(ctx),
            );
        };
        for _ in 0..3 {
            draw(vec![]);
        }
        let (yes, no) = ctx
            .data(|data| {
                data.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("backup-confirm-actions"))
            })
            .unwrap();
        let pos = if accept { yes.center() } else { no.center() };
        for pressed in [true, false] {
            draw(vec![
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

    #[test]
    fn backup_confirmation_cancel_restore_restart_and_corruption_preserve_boundaries() {
        let (ctx, mut app, root) = fixture();
        let source = app.storage.as_ref().unwrap().dir.clone();
        let destination = root.join("roundtrip-backup");
        let assets = wordweave5::assets::AssetStore::new(source.clone());
        let original = assets
            .put(
                wordweave5::assets::AssetKind::AudioWav,
                b"RIFF\x04\0\0\0WAVE",
            )
            .unwrap();
        app.progress.settings.minutes = 7;
        app.progress.chats[0].draft = "バックアップ時の会話".into();
        app.progress.study_seconds.insert("2026-09-26".into(), 321);
        app.storage.as_ref().unwrap().save(&app.progress).unwrap();
        app.export_backup_to(&destination).unwrap();
        let saved = app.progress.clone();
        let deck = model::deck_text(&app.deck);
        app.progress.chats[0].draft = "復元直前の未保存会話".into();
        app.progress.settings.minutes = 11;
        app.begin_settings_edit();
        app.settings_editor.draft.minutes = 23;
        let before = serde_json::to_value(&app.progress).unwrap();
        assert!(app.prepare_restore_from(destination.clone()).is_err());
        assert!(app.backup_restore.is_none());
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), before);
        assert_eq!(app.settings_editor.draft.minutes, 23);
        assert_eq!(
            app.storage
                .as_ref()
                .unwrap()
                .load()
                .unwrap()
                .settings
                .minutes,
            7
        );

        app.cancel_settings(&ctx);
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), before);
        app.prepare_restore_from(destination.clone()).unwrap();
        confirm(&ctx, &mut app, false);
        assert!(app.backup_restore.is_none());
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), before);
        app.prepare_restore_from(destination.clone()).unwrap();
        confirm(&ctx, &mut app, true);
        assert!(app.backup_restore.is_none());
        assert_eq!(
            serde_json::to_value(&app.progress).unwrap(),
            serde_json::to_value(&saved).unwrap()
        );
        assert_eq!(model::deck_text(&app.deck), deck);
        app.begin_settings_edit();
        assert_eq!(app.settings_editor.draft.minutes, 7);
        assert!(!app.settings_changed());
        assert_eq!(assets.read(&original).unwrap(), b"RIFF\x04\0\0\0WAVE");
        let snapshots: Vec<_> = std::fs::read_dir(source.join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("progress-memory-before-restore-")
            })
            .collect();
        assert_eq!(snapshots.len(), 1);
        let snapshot: Progress =
            serde_json::from_slice(&std::fs::read(&snapshots[0]).unwrap()).unwrap();
        assert_eq!(snapshot.chats[0].draft, "復元直前の未保存会話");
        assert_eq!(snapshot.settings.minutes, 11); // never the uncommitted settings draft

        std::fs::write(destination.join("progress.json"), b"corrupt").unwrap();
        assert!(backup::prepare(destination).is_err());
        drop(app);
        let reopened = WordApp::new_with_storage(&egui::Context::default(), Storage::at(source));
        assert_eq!(reopened.progress.settings.minutes, 7);
        assert_eq!(reopened.progress.chats[0].draft, saved.chats[0].draft);
        assert_eq!(reopened.progress.study_seconds, saved.study_seconds);
        assert_eq!(model::deck_text(&reopened.deck), deck);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }
}

// C0-O author-owned: private projections and independent C0-03/04/05 oracles.
#[cfg(test)]
pub(super) mod c0_evidence_tests {
    use super::super::qwen_reading_ui::{c0_qwen_owner_tests as qwen, QwenRetirementObservation};
    use super::*;
    use std::rc::Rc;

    // Only this adapter depends on unspecified private storage layout. It reads
    // production snapshots; it never repairs, collects, or manufactures evidence.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct OwnerProbe {
        pub owner: u64,
        pub generation: u64,
        pub lifecycle: &'static str,
        pub adoption_revoked: bool,
        pub retirement: Option<RetirementProbe>,
        pub runtime_unknown: bool,
        pub media_lost: [bool; 3],
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct RetirementProbe {
        pub owner: u64,
        pub generation: u64,
        pub serial: u64,
        pub phase: wordweave5::qwen_reading::ReadingPhase,
        pub worker: bool,
        pub finished: Option<bool>,
        pub reapers: (usize, usize),
        pub content: [bool; 6], // controller audio/prepared/result/draft, raw, sent
        pub owners: [bool; 4],  // runtime, recorder, decoder, speaker
    }

    pub(crate) fn retirement(dto: &QwenRetirementObservation) -> RetirementProbe {
        let c = &dto.controller;
        RetirementProbe {
            owner: c.owner(),
            generation: c.generation(),
            serial: c.serial(),
            phase: c.phase(),
            worker: c.worker_present(),
            finished: c.worker_finished(),
            reapers: (c.reaper_count(), c.unfinished_reapers()),
            content: [
                c.has_audio(),
                c.has_prepared(),
                c.has_result(),
                c.has_settings_draft(),
                dto.has_raw_audio,
                dto.has_sent_preview,
            ],
            owners: [
                dto.runtime_present,
                dto.recorder_present,
                dto.audio_job_present,
                dto.speaker_present,
            ],
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct Probe {
        pub epoch: u64,
        pub lost: bool,
        pub never_started: bool,
        pub owners: Vec<OwnerProbe>,
    }

    pub(crate) fn probe(evidence: &RestoreRuntimeEvidence) -> Probe {
        let s = evidence.snapshot();
        Probe {
            epoch: s.epoch,
            lost: s.coverage_lost,
            never_started: s.qwen_never_started,
            owners: s
                .owners
                .iter()
                .map(|(owner, record)| OwnerProbe {
                    owner: *owner,
                    generation: record.generation,
                    lifecycle: match record.lifecycle {
                        RuntimeOwnerState::NeverStarted => "NeverStarted",
                        RuntimeOwnerState::Live => "Live",
                        RuntimeOwnerState::Retiring => "Retiring",
                        RuntimeOwnerState::Quiesced => "Quiesced",
                        RuntimeOwnerState::Unknown => "Unknown",
                    },
                    adoption_revoked: record.adoption_revoked,
                    retirement: record.retirement.as_ref().map(retirement),
                    runtime_unknown: record.runtime_shutdown_unobserved,
                    media_lost: record.media_owner_lost,
                })
                .collect(),
        }
    }

    pub(crate) fn owner(evidence: &RestoreRuntimeEvidence, id: u64) -> OwnerProbe {
        probe(evidence)
            .owners
            .into_iter()
            .find(|o| o.owner == id)
            .expect("registered owner must survive dialog destruction")
    }

    pub(crate) fn observe_ready(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(matches!(s.decision, RestoreRuntimeDecision::Ready));
        assert!(s.busy_reasons.is_empty());
        assert!(s.unsaved_reasons.is_empty());
        assert!(s.unknown_reasons.is_empty());
    }
    pub(crate) fn observe_blocked(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(matches!(s.decision, RestoreRuntimeDecision::Blocked));
        assert!(s.unknown_reasons.is_empty());
        assert!(!s.busy_reasons.is_empty() || !s.unsaved_reasons.is_empty());
    }

    pub(crate) fn observe_busy_and_blocked(app: &WordApp) {
        observe_blocked(app);
        assert!(!app.observe_restore_runtime().busy_reasons.is_empty());
    }

    pub(crate) fn observe_unknown(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(matches!(s.decision, RestoreRuntimeDecision::Unknown));
        assert!(
            !s.unknown_reasons.is_empty(),
            "missing media/host coverage needs a reason"
        );
    }

    pub(crate) fn observe_busy_and_unknown(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(matches!(s.decision, RestoreRuntimeDecision::Unknown));
        assert!(!s.unknown_reasons.is_empty());
        assert!(
            !s.busy_reasons.is_empty(),
            "Unknown must not erase positively observed busy reasons"
        );
    }

    pub(crate) fn hold_state_while(evidence: &RestoreRuntimeEvidence, action: impl FnOnce()) {
        let _guard = evidence.state.borrow_mut();
        action();
    }

    #[test]
    fn c005_initial_qwen_scope_is_known_but_distinct_per_host() {
        let a = RestoreRuntimeEvidence::new_qwen_scope();
        let b = RestoreRuntimeEvidence::new_qwen_scope();
        assert_eq!(
            probe(&a),
            Probe {
                epoch: 0,
                lost: false,
                never_started: true,
                owners: vec![]
            }
        );
        assert_eq!(probe(&b), probe(&a));
        let first = a.snapshot();
        assert!(Rc::ptr_eq(&first.scope, &a.snapshot().scope));
        assert!(
            !Rc::ptr_eq(&first.scope, &b.snapshot().scope),
            "equal counts/epoch are not equal scope"
        );
    }

    #[test]
    fn c003_retirement_records_before_drop_but_collection_requires_adoption_revoked() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = qwen::bound(evidence.clone());
        let id = d.controller.runtime_snapshot().owner();
        assert_eq!(owner(&evidence, id).lifecycle, "Live");
        let dto = qwen::dto(&d);
        assert!(matches!(
            evidence.retire_qwen(&dto),
            RetirementRecordOutcome::Recorded
        ));
        let retired = probe(&evidence);
        assert_eq!(owner(&evidence, id).lifecycle, "Retiring");
        assert!(!owner(&evidence, id).adoption_revoked);
        evidence.collect_finished();
        assert_eq!(
            probe(&evidence),
            retired,
            "a live controller can still adopt; no quiescence"
        );
        d.close();
        drop(d);
        assert_eq!(
            owner(&evidence, id).lifecycle,
            "Retiring",
            "snapshot does not collect"
        );
        evidence.collect_finished();
        let done = owner(&evidence, id);
        assert_eq!(done.lifecycle, "Quiesced");
        assert!(done.adoption_revoked);
        assert!(done.generation > dto.controller.generation());
        assert_eq!(
            done.retirement,
            Some(retirement(&dto)),
            "final generation is separate from initial DTO"
        );
        let epoch = probe(&evidence).epoch;
        assert!(epoch > retired.epoch);
        evidence.collect_finished();
        assert_eq!(
            probe(&evidence).epoch,
            epoch,
            "collect completion exactly once"
        );
    }

    #[test]
    fn c004_same_retirement_is_idempotent_but_overwrite_is_sticky_loss() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        let dto = qwen::dto(&d);
        assert!(matches!(
            evidence.retire_qwen(&dto),
            RetirementRecordOutcome::Recorded
        ));
        let original = probe(&evidence);
        assert!(matches!(
            evidence.retire_qwen(&dto),
            RetirementRecordOutcome::AlreadyRecorded
        ));
        assert_eq!(probe(&evidence), original);
        let mut changed = dto.clone();
        changed.has_raw_audio = true;
        assert!(matches!(
            evidence.retire_qwen(&changed),
            RetirementRecordOutcome::Lost
        ));
        assert!(probe(&evidence).lost);
        assert_eq!(
            owner(&evidence, dto.controller.owner()).retirement,
            Some(retirement(&dto))
        );
        drop(d);
        evidence.collect_finished();
        assert!(probe(&evidence).lost);
    }

    #[test]
    fn c005_transient_read_conflict_does_not_equal_lost_transition() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        let before = probe(&evidence);
        hold_state_while(&evidence, || {
            assert!(
                evidence.snapshot().coverage_lost,
                "contended observer reports Unknown"
            );
        });
        assert_eq!(
            probe(&evidence),
            before,
            "read conflict must not manufacture a sticky transition loss"
        );
        hold_state_while(&evidence, || {
            evidence.note_qwen_transition(
                d.controller.runtime_snapshot().owner(),
                RuntimeTransition::ControllerChanged,
            );
        });
        assert!(probe(&evidence).lost);
        evidence.collect_finished();
        assert!(probe(&evidence).lost);
    }

    #[test]
    fn c005_unknown_registration_duplicate_and_owner_mismatch_never_reset() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        evidence.register_qwen(
            &d.controller.runtime_snapshot(),
            d.controller.runtime_witness(),
        );
        assert!(
            probe(&evidence).lost,
            "duplicate registration is not an idle reset"
        );
        let other = qwen::unbound();
        assert!(matches!(
            evidence.retire_qwen(&qwen::dto(&other)),
            RetirementRecordOutcome::Lost
        ));
        evidence.note_qwen_transition(
            other.controller.runtime_snapshot().owner(),
            RuntimeTransition::ControllerChanged,
        );
        drop(d);
        evidence.collect_finished();
        assert!(probe(&evidence).lost);
        assert!(!probe(&evidence).never_started);
        let fresh = RestoreRuntimeEvidence::new_qwen_scope();
        fresh.register_qwen(
            &other.controller.runtime_snapshot(),
            qwen::unbound().controller.runtime_witness(),
        );
        assert!(
            probe(&fresh).lost,
            "snapshot and witness must refer to the same owner"
        );
    }

    #[test]
    fn c005_overflow_rejects_retirement_and_cannot_reuse_saturated_stamp() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        evidence.state.borrow_mut().epoch = u64::MAX;
        assert!(matches!(
            evidence.retire_qwen(&qwen::dto(&d)),
            RetirementRecordOutcome::Lost
        ));
        assert!(probe(&evidence).lost);
        assert!(owner(&evidence, d.controller.runtime_snapshot().owner())
            .retirement
            .is_none());
        evidence.note_qwen_transition(
            d.controller.runtime_snapshot().owner(),
            RuntimeTransition::ControllerChanged,
        );
        assert_eq!(probe(&evidence).epoch, u64::MAX);
        assert!(probe(&evidence).lost);
    }

    #[test]
    fn c005_same_count_owner_aba_and_media_aba_change_epoch_without_erasing_loss() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        let first_owner = d.controller.runtime_snapshot().owner();
        let first = probe(&evidence);
        drop(d);
        evidence.collect_finished();
        let next = qwen::bound(evidence.clone());
        let next_owner = next.controller.runtime_snapshot().owner();
        assert_ne!(first_owner, next_owner);
        assert!(probe(&evidence).epoch > first.epoch);
        for kind in [
            MediaOwnerKind::Recorder,
            MediaOwnerKind::AudioLoad,
            MediaOwnerKind::Speaker,
        ] {
            let before = probe(&evidence).epoch;
            evidence.note_qwen_transition(
                next_owner,
                RuntimeTransition::MediaOwnerChanged {
                    kind,
                    present: true,
                    lost: false,
                },
            );
            assert!(probe(&evidence).epoch > before);
            let started = probe(&evidence).epoch;
            evidence.note_qwen_transition(
                next_owner,
                RuntimeTransition::MediaOwnerChanged {
                    kind,
                    present: false,
                    lost: true,
                },
            );
            assert!(probe(&evidence).epoch > started);
        }
        assert_eq!(owner(&evidence, next_owner).media_lost, [true; 3]);
        drop(next);
        evidence.collect_finished();
        assert_eq!(owner(&evidence, next_owner).media_lost, [true; 3]);
    }
}

// I3-C0-D: author-owned adapter is the only dependency on new private layout.
#[cfg(test)]
pub(super) mod c0_audio_load_evidence_tests {
    use super::super::qwen_reading_ui::{
        c0_audio_load_owner_tests::{wait, Files},
        c0_qwen_owner_tests as qwen,
    };
    use super::*;
    use qwen_audio::{AudioLoadIdentity, AudioLoadReceiverState, AudioLoadThreadState};

    pub(crate) struct LoadProbe {
        pub owner: u64,
        pub disposition: &'static str,
        pub finished: bool,
        pub quiesced: bool,
        pub decoder_unknown: bool,
    }
    pub(crate) fn load(e: &RestoreRuntimeEvidence, id: &AudioLoadIdentity) -> LoadProbe {
        let s = e.snapshot();
        let r = s
            .audio_loads
            .get(id)
            .expect("same real identity must be retained by production registration");
        LoadProbe {
            owner: r.owner,
            disposition: match r.disposition {
                AudioLoadDisposition::Awaiting => "Awaiting",
                AudioLoadDisposition::Handling => "Handling",
                AudioLoadDisposition::Adopted => "Adopted",
                AudioLoadDisposition::Discarded => "Discarded",
            },
            finished: r.thread_state == AudioLoadThreadState::Finished,
            quiesced: r.quiesced,
            decoder_unknown: r.decoder_stop_unobserved,
        }
    }
    pub(crate) fn pending_count(e: &RestoreRuntimeEvidence) -> usize {
        e.state.borrow().audio_load_witnesses.len()
    }
    pub(crate) fn retirement(e: &RestoreRuntimeEvidence, owner: u64) -> QwenRetirementObservation {
        e.snapshot().owners[&owner].retirement.clone().unwrap()
    }
    fn register(
        e: &RestoreRuntimeEvidence,
        d: &super::super::qwen_reading_ui::QwenDialog,
        job: &qwen_audio::AudioLoadJob,
    ) -> u64 {
        let c = d.restore_runtime_snapshot().controller;
        e.register_audio_load(c.owner(), c.generation(), job.runtime_witness());
        c.owner()
    }
    fn lost(e: &RestoreRuntimeEvidence) {
        assert!(e.snapshot().coverage_lost);
    }

    #[test]
    fn d04_receiver_terminal_matrix_rejects_open_and_adopted_dropped() {
        // Real receiver transitions; only the host disposition is deliberately inconsistent.
        for (handling, discard_job, adopt) in [
            (true, false, true),
            (true, false, false),
            (true, true, true),
            (false, false, false),
        ] {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let mut job = Some(files.job());
            let w = job.as_ref().unwrap().runtime_witness();
            let owner = register(&e, &d, job.as_ref().unwrap());
            wait(&w);
            e.collect_finished();
            assert_eq!(pending_count(&e), 0);
            if discard_job {
                drop(job.take());
            }
            if handling {
                e.note_audio_load(owner, &w.identity(), AudioLoadDisposition::Handling);
            }
            e.note_audio_load(
                owner,
                &w.identity(),
                if adopt {
                    AudioLoadDisposition::Adopted
                } else {
                    AudioLoadDisposition::Discarded
                },
            );
            for _ in 0..2 {
                lost(&e);
                assert!(!load(&e, &w.identity()).quiesced);
                e.collect_finished();
            }
            drop(job.take());
            e.collect_finished();
            lost(&e);
            assert!(
                !load(&e, &w.identity()).quiesced,
                "later receiver change must not erase contradictory evidence"
            );
        }
    }

    #[test]
    fn d04_consumed_handling_is_not_quiesced_then_terminal_is_idempotent() {
        for adopt in [true, false] {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let mut job = files.job();
            let w = job.runtime_witness();
            let owner = register(&e, &d, &job);
            wait(&w);
            e.collect_finished();
            assert_eq!(pending_count(&e), 0);
            assert!(job.try_take().unwrap().is_ok());
            assert!(w.snapshot().receiver_state() == AudioLoadReceiverState::Consumed);
            assert!(
                !load(&e, &w.identity()).quiesced,
                "Consumed plus Awaiting is not adoption"
            );
            e.note_audio_load(owner, &w.identity(), AudioLoadDisposition::Handling);
            assert!(!load(&e, &w.identity()).quiesced);
            e.note_audio_load(
                owner,
                &w.identity(),
                if adopt {
                    AudioLoadDisposition::Adopted
                } else {
                    AudioLoadDisposition::Discarded
                },
            );
            assert!(load(&e, &w.identity()).quiesced);
            let epoch = e.snapshot().epoch;
            e.note_audio_load(
                owner,
                &w.identity(),
                if adopt {
                    AudioLoadDisposition::Adopted
                } else {
                    AudioLoadDisposition::Discarded
                },
            );
            e.collect_finished();
            assert_eq!(e.snapshot().epoch, epoch);
            assert!(load(&e, &w.identity()).quiesced);
            e.note_audio_load(
                owner,
                &w.identity(),
                if adopt {
                    AudioLoadDisposition::Discarded
                } else {
                    AudioLoadDisposition::Adopted
                },
            );
            lost(&e);
            assert!(!load(&e, &w.identity()).quiesced);
        }
    }

    #[test]
    fn d04_duplicate_wrong_owner_and_unregistered_identity_fail_closed() {
        for fault in 0..3 {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let a = qwen::bound(e.clone());
            let b = qwen::bound(e.clone());
            let job = files.job();
            let w = job.runtime_witness();
            let owner = register(&e, &a, &job);
            match fault {
                0 => e.register_audio_load(
                    owner,
                    a.restore_runtime_snapshot().controller.generation(),
                    w.clone(),
                ),
                1 => e.register_audio_load(
                    b.restore_runtime_snapshot().controller.owner(),
                    b.restore_runtime_snapshot().controller.generation(),
                    w.clone(),
                ),
                _ => {
                    let other = files.job();
                    e.note_audio_load(
                        owner,
                        &other.runtime_witness().identity(),
                        AudioLoadDisposition::Discarded,
                    );
                }
            }
            lost(&e);
            drop(job);
            wait(&w);
            e.collect_finished();
            lost(&e);
        }
    }

    #[test]
    fn d04_borrow_retry_preserves_witness_but_event_loss_and_overflow_are_sticky() {
        for fault in 0..3 {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let job = files.job();
            let w = job.runtime_witness();
            let owner = register(&e, &d, &job);
            wait(&w);
            if fault == 2 {
                e.state.borrow_mut().epoch = u64::MAX;
            } else {
                let guard = e.state.borrow_mut();
                e.collect_finished();
                assert!(e.snapshot().coverage_lost);
                if fault == 1 {
                    e.note_audio_load(owner, &w.identity(), AudioLoadDisposition::Discarded);
                }
                drop(guard);
                assert_eq!(
                    pending_count(&e),
                    1,
                    "contended collector cannot discard custody"
                );
            }
            e.collect_finished();
            if fault == 0 {
                assert!(!e.snapshot().coverage_lost);
                assert_eq!(pending_count(&e), 0);
            } else {
                lost(&e);
                if fault == 2 {
                    assert_eq!(pending_count(&e), 1);
                }
            }
            assert!(!load(&e, &w.identity()).quiesced);
        }
    }

    #[test]
    fn d04_registered_completion_preserves_legacy_media_runtime_and_decoder_unknown() {
        for kind in [
            MediaOwnerKind::Recorder,
            MediaOwnerKind::AudioLoad,
            MediaOwnerKind::Speaker,
        ] {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = qwen::bound(e.clone());
            let job = files.job();
            let w = job.runtime_witness();
            let owner = register(&e, &d, &job);
            e.note_qwen_transition(
                owner,
                RuntimeTransition::MediaOwnerChanged {
                    kind,
                    present: false,
                    lost: true,
                },
            );
            e.note_qwen_transition(owner, RuntimeTransition::RuntimeCreated);
            drop(job);
            e.note_audio_load(owner, &w.identity(), AudioLoadDisposition::Discarded);
            wait(&w);
            e.collect_finished();
            super::h_d_unproven_fixture::freeze_unproven_decoder(&e, &w.identity());
            d.close();
            drop(d);
            e.collect_finished();
            let p = load(&e, &w.identity());
            assert!(p.finished && p.quiesced && p.decoder_unknown);
            let s = e.snapshot();
            let o = &s.owners[&owner];
            assert!(o.media_owner_lost[kind.index()] && o.runtime_shutdown_unobserved);
            assert!(o.lifecycle != RuntimeOwnerState::Quiesced);
        }
    }

    #[test]
    fn d04_registration_loss_boundaries_and_failed_start_never_repair_loss() {
        for fault in 0..4 {
            let mut files = Files::new();
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = qwen::bound(e.clone());
            let c = d.restore_runtime_snapshot().controller;
            let job = files.job();
            let w = job.runtime_witness();
            match fault {
                0 => {
                    let _guard = e.state.borrow_mut();
                    e.register_audio_load(c.owner(), c.generation(), w.clone());
                }
                1 => e.register_audio_load(c.owner(), u64::MAX, w.clone()),
                2 => {
                    d.close();
                    e.register_audio_load(c.owner(), c.generation(), w.clone());
                }
                _ => e.register_audio_load(u64::MAX, c.generation(), w.clone()),
            }
            lost(&e);
            e.note_audio_start_failed(c.owner());
            drop(job);
            wait(&w);
            e.collect_finished();
            lost(&e);
        }
    }

    #[test]
    fn d04_finished_snapshot_does_not_commit_quiescence_before_collection() {
        let mut files = Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let job = files.job();
        let w = job.runtime_witness();
        let id = w.identity();
        let owner = register(&e, &d, &job);
        drop(job);
        assert!(w.snapshot().receiver_state() == AudioLoadReceiverState::Dropped);
        e.note_audio_load(owner, &id, AudioLoadDisposition::Discarded);
        wait(&w);
        let epoch = e.state.borrow().epoch;
        for _ in 0..2 {
            let snapshot = e.snapshot();
            assert!(!snapshot.coverage_lost);
            let observed = snapshot
                .audio_loads
                .get(&id)
                .expect("registered real identity");
            assert_eq!(observed.owner, owner);
            assert!(matches!(
                observed.disposition,
                AudioLoadDisposition::Discarded
            ));
            assert!(observed.thread_state == AudioLoadThreadState::Finished);
            assert!(
                !observed.quiesced,
                "read-only Finished is not collector confirmation"
            );
            assert_eq!(snapshot.epoch, epoch);
            let retained = e.state.borrow();
            assert!(retained.audio_load_witnesses.contains_key(&id));
            assert_eq!(retained.epoch, epoch, "snapshot must not mutate the ledger");
        }
        e.collect_finished();
        let collected = load(&e, &id);
        assert!(collected.finished && collected.quiesced);
        assert_eq!(collected.disposition, "Discarded");
        assert!(!e.state.borrow().audio_load_witnesses.contains_key(&id));
        assert_eq!(e.snapshot().epoch, epoch + 1);
    }

    #[test]
    fn d04_untracked_audio_presence_retirement_keeps_coverage_and_legacy_loss() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = qwen::bound(e.clone());
        let dialog = d.restore_runtime_snapshot();
        let owner = dialog.controller.owner();
        assert!(!dialog.audio_job_present);
        assert!(dialog.audio_load_identity.is_none());
        e.note_qwen_transition(
            owner,
            RuntimeTransition::MediaOwnerChanged {
                kind: MediaOwnerKind::AudioLoad,
                present: true,
                lost: false,
            },
        );
        assert!(e.snapshot().owners[&owner].media_present[1]);
        assert!(
            e.snapshot().audio_loads.is_empty(),
            "generic presence supplies no load identity"
        );
        d.close();
        drop(d);
        for _ in 0..2 {
            e.collect_finished();
            let snapshot = e.snapshot();
            assert!(
                snapshot.coverage_lost,
                "unmatched presence must fail closed"
            );
            let owner = &snapshot.owners[&owner];
            assert!(
                owner.media_owner_lost[1],
                "untracked AudioLoad keeps legacy loss"
            );
            assert!(owner.lifecycle != RuntimeOwnerState::Quiesced);
        }
    }
}

#[cfg(test)]
pub(super) mod c0_recorder_evidence_tests {
    use super::super::qwen_reading_ui::{c0_qwen_owner_tests as qwen, QwenDialog};
    use super::*;
    use crate::media::c0_recorder_tests::{synthetic, Case};
    use crate::media::{Recorder, RecorderAttempt, RecorderIdentity, RecorderWitness};

    pub(crate) struct RecordProbe {
        pub(crate) owner: u64,
        pub(crate) disposition: &'static str,
        pub(crate) quiesced: bool,
    }
    pub(crate) fn record(e: &RestoreRuntimeEvidence, id: &RecorderIdentity) -> RecordProbe {
        let s = e.snapshot();
        let r = s
            .recorders
            .get(id)
            .expect("registered real recorder identity");
        RecordProbe {
            owner: match r.owner {
                RecorderOwner::Qwen(owner) => owner,
                RecorderOwner::Host => {
                    panic!("Qwen recorder fixture unexpectedly owns host recorder")
                }
            },
            disposition: match r.disposition {
                RecorderDisposition::Starting => "Starting",
                RecorderDisposition::Active => "Active",
                RecorderDisposition::Handling => "Handling",
                RecorderDisposition::Adopted => "Adopted",
                RecorderDisposition::Discarded => "Discarded",
            },
            quiesced: r.quiesced,
        }
    }
    pub(crate) fn count(e: &RestoreRuntimeEvidence) -> usize {
        e.snapshot().recorders.len()
    }
    pub(crate) fn all_quiesced(e: &RestoreRuntimeEvidence) -> bool {
        let s = e.snapshot();
        !s.recorders.is_empty() && s.recorders.values().all(|r| r.quiesced)
    }
    fn register(
        e: &RestoreRuntimeEvidence,
        d: &QwenDialog,
        case: Case,
    ) -> (RecorderWitness, Recorder) {
        let a = RecorderAttempt::new();
        let w = a.witness();
        let c = d.restore_runtime_snapshot().controller;
        e.register_recorder(c.owner(), c.generation(), w.clone());
        let r = synthetic(a, case).unwrap();
        e.note_recorder(c.owner(), &w.identity(), RecorderDisposition::Active);
        (w, r)
    }
    #[test]
    fn r03_collection_and_adoption_in_both_orders_require_both_proofs() {
        for collection_first in [true, false] {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let owner = d.restore_runtime_snapshot().controller.owner();
            let (w, r) = register(&e, &d, Case::default());
            let id = w.identity();
            e.note_recorder(owner, &id, RecorderDisposition::Handling);
            let take = r.finish_with_warning().unwrap();
            assert!(!take.wav.is_empty());
            if collection_first {
                e.collect_finished();
                assert!(!record(&e, &id).quiesced);
                assert!(e.state.borrow().recorder_witnesses.is_empty());
            }
            e.note_recorder(owner, &id, RecorderDisposition::Adopted);
            if !collection_first {
                let epoch = e.snapshot().epoch;
                for _ in 0..3 {
                    let s = e.snapshot();
                    assert!(!s.recorders[&id].quiesced);
                    assert!(!s.recorders[&id].collected);
                    assert_eq!(s.epoch, epoch);
                }
                assert!(e.state.borrow().recorder_witnesses.contains_key(&id));
                e.collect_finished();
            }
            assert!(record(&e, &id).quiesced);
            let epoch = e.snapshot().epoch;
            e.note_recorder(owner, &id, RecorderDisposition::Adopted);
            e.collect_finished();
            assert_eq!(e.snapshot().epoch, epoch);
        }
    }
    #[test]
    fn r03_each_retained_callback_blocks_collection_after_discard() {
        for i in [0, 1] {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let owner = d.restore_runtime_snapshot().controller.owner();
            let case = Case {
                hold_guard: Some(i),
                ..Case::default()
            };
            let p = case.probe.clone();
            let (w, r) = register(&e, &d, case);
            let id = w.identity();
            e.note_recorder(owner, &id, RecorderDisposition::Handling);
            r.cancel();
            e.note_recorder(owner, &id, RecorderDisposition::Discarded);
            e.collect_finished();
            let s = e.snapshot();
            assert!(!s.recorders[&id].quiesced);
            assert!(!s.recorders[&id].collected);
            assert!(e.state.borrow().recorder_witnesses.contains_key(&id));
            p.release();
            e.collect_finished();
            assert!(record(&e, &id).quiesced);
        }
    }
    #[test]
    fn r03_invalid_owner_key_reverse_and_mismatched_outcome_are_sticky() {
        for fault in 0..5 {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let owner = d.restore_runtime_snapshot().controller.owner();
            let (w, r) = register(&e, &d, Case::default());
            let id = w.identity();
            match fault {
                0 => e.note_recorder(u64::MAX, &id, RecorderDisposition::Handling),
                1 => e.note_recorder(
                    owner,
                    &RecorderAttempt::new().witness().identity(),
                    RecorderDisposition::Handling,
                ),
                2 => e.note_recorder(owner, &id, RecorderDisposition::Starting),
                3 => e.note_recorder(owner, &id, RecorderDisposition::Adopted),
                _ => {
                    e.note_recorder(owner, &id, RecorderDisposition::Handling);
                }
            }
            r.cancel();
            if fault == 4 {
                e.note_recorder(owner, &id, RecorderDisposition::Adopted);
            }
            assert!(e.snapshot().coverage_lost);
            e.collect_finished();
            assert!(e.snapshot().coverage_lost);
            assert!(!record(&e, &id).quiesced);
        }
    }
    #[test]
    fn r03_duplicate_wrong_generation_retired_and_unregistered_owner_rejected() {
        for fault in 0..5 {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let mut d = qwen::bound(e.clone());
            let c = d.restore_runtime_snapshot().controller;
            let a = RecorderAttempt::new();
            let w = a.witness();
            match fault {
                0 => {
                    e.register_recorder(c.owner(), c.generation(), w.clone());
                    e.register_recorder(c.owner(), c.generation(), w.clone());
                }
                1 => e.register_recorder(c.owner(), c.generation() + 1, w.clone()),
                2 => {
                    d.close();
                    e.register_recorder(c.owner(), c.generation(), w.clone());
                }
                3 => e.register_recorder(u64::MAX, c.generation(), w.clone()),
                _ => {
                    let other = qwen::bound(e.clone());
                    e.register_recorder(c.owner(), c.generation(), w.clone());
                    let b = other.restore_runtime_snapshot().controller;
                    e.register_recorder(b.owner(), b.generation(), w.clone());
                }
            }
            assert!(e.snapshot().coverage_lost);
            drop(synthetic(a, Case::default()).unwrap());
            e.collect_finished();
            assert!(e.snapshot().coverage_lost);
            assert!(!all_quiesced(&e));
        }
    }
    #[test]
    fn r03_read_and_collector_conflict_retry_but_transition_loss_is_sticky() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let owner = d.restore_runtime_snapshot().controller.owner();
        let (w, r) = register(&e, &d, Case::default());
        let id = w.identity();
        e.note_recorder(owner, &id, RecorderDisposition::Handling);
        r.cancel();
        e.note_recorder(owner, &id, RecorderDisposition::Discarded);
        let epoch = e.snapshot().epoch;
        {
            let _held = e.state.borrow_mut();
            assert!(e.snapshot().coverage_lost);
            e.collect_finished();
        }
        assert!(!e.snapshot().coverage_lost);
        assert_eq!(e.snapshot().epoch, epoch);
        assert!(e.state.borrow().recorder_witnesses.contains_key(&id));
        e.collect_finished();
        assert!(record(&e, &id).quiesced);
        let (w2, r2) = register(&e, &d, Case::default());
        {
            let _held = e.state.borrow_mut();
            e.note_recorder(owner, &w2.identity(), RecorderDisposition::Handling);
        }
        r2.cancel();
        e.collect_finished();
        assert!(e.snapshot().coverage_lost);
        assert!(!record(&e, &w2.identity()).quiesced);
    }
    #[test]
    fn r03_epoch_overflow_never_confirms_or_removes_pending_witness() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let owner = d.restore_runtime_snapshot().controller.owner();
        let (w, r) = register(&e, &d, Case::default());
        let id = w.identity();
        e.note_recorder(owner, &id, RecorderDisposition::Handling);
        r.cancel();
        e.note_recorder(owner, &id, RecorderDisposition::Discarded);
        e.state.borrow_mut().epoch = u64::MAX;
        e.collect_finished();
        let s = e.snapshot();
        assert!(s.coverage_lost);
        assert!(!s.recorders[&id].quiesced);
        assert!(!s.recorders[&id].collected);
        assert!(e.state.borrow().recorder_witnesses.contains_key(&id));
    }
    #[test]
    fn r03_old_media_loss_and_decoder_unknown_survive_recorder_completion() {
        let mut files = super::super::qwen_reading_ui::c0_audio_load_owner_tests::Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let c = d.restore_runtime_snapshot().controller;
        let job = files.job();
        let load = job.runtime_witness();
        e.register_audio_load(c.owner(), c.generation(), load.clone());
        for kind in [MediaOwnerKind::Recorder, MediaOwnerKind::Speaker] {
            e.note_qwen_transition(
                c.owner(),
                RuntimeTransition::MediaOwnerChanged {
                    kind,
                    present: false,
                    lost: true,
                },
            );
        }
        drop(job);
        e.note_audio_load(c.owner(), &load.identity(), AudioLoadDisposition::Discarded);
        super::super::qwen_reading_ui::c0_audio_load_owner_tests::wait(&load);
        e.collect_finished();
        super::h_d_unproven_fixture::freeze_unproven_decoder(&e, &load.identity());
        let (w, r) = register(&e, &d, Case::default());
        e.note_recorder(c.owner(), &w.identity(), RecorderDisposition::Handling);
        r.cancel();
        e.note_recorder(c.owner(), &w.identity(), RecorderDisposition::Discarded);
        e.collect_finished();
        assert!(record(&e, &w.identity()).quiesced);
        let s = e.snapshot();
        assert!(s.owners[&c.owner()].media_owner_lost[0]);
        assert!(s.owners[&c.owner()].media_owner_lost[2]);
        assert!(s.audio_loads[&load.identity()].decoder_stop_unobserved);
    }

    #[test]
    fn r03_wordapp_observation_preserves_drafts_ink_storage_and_recorder() {
        #[derive(Debug, PartialEq, Eq)]
        enum TreeEntry {
            Directory,
            File(Vec<u8>),
        }
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Err(error) = std::fs::remove_dir_all(&self.0) {
                    if std::thread::panicking() {
                        eprintln!("fixture cleanup failed at {}: {error}", self.0.display());
                    } else {
                        panic!("fixture cleanup failed at {}: {error}", self.0.display());
                    }
                }
            }
        }
        fn tree(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, TreeEntry> {
            fn visit(
                root: &std::path::Path,
                path: &std::path::Path,
                out: &mut std::collections::BTreeMap<PathBuf, TreeEntry>,
            ) {
                for entry in std::fs::read_dir(path).unwrap() {
                    let path = entry.unwrap().path();
                    let relative = path.strip_prefix(root).unwrap().to_path_buf();
                    let metadata = std::fs::symlink_metadata(&path).unwrap();
                    let kind = metadata.file_type();
                    assert!(!kind.is_symlink(), "isolated fixture must contain no links");
                    if relative == std::path::Path::new("data").join("app.lock") {
                        // Storage holds an exclusive Windows byte-range lock.
                        // A regular zero-length file has exactly one possible byte sequence.
                        assert!(kind.is_file(), "fixture lock must be a regular file");
                        assert_eq!(metadata.len(), 0, "fixture lock must remain empty");
                        out.insert(relative, TreeEntry::File(vec![]));
                    } else if kind.is_dir() {
                        out.insert(relative, TreeEntry::Directory);
                        visit(root, &path, out);
                    } else {
                        assert!(
                            kind.is_file(),
                            "fixture must contain only regular files/directories"
                        );
                        out.insert(relative, TreeEntry::File(std::fs::read(path).unwrap()));
                    }
                }
            }
            let mut out = std::collections::BTreeMap::new();
            visit(root, root, &mut out);
            out
        }
        let (_, app_value, root) = crate::app::harness_tests::fixture();
        let cleanup = Cleanup(root.clone());
        // Declared after cleanup so unwinding drops Storage and its lock first.
        let mut app = app_value;
        app.progress
            .japanese_drafts
            .insert("synthetic".into(), "消さない日本語下書き".into());
        app.progress.chats[0].draft = "未送信の合成文".into();
        app.ink.strokes = vec![vec![[0.1, 0.2], [0.3, 0.4]]];
        app.storage.as_ref().unwrap().save(&app.progress).unwrap();
        let e = app.restore_runtime_evidence.clone();
        let mut d = qwen::bound(e.clone());
        let case = Case::default();
        let p = case.probe.clone();
        let w = super::super::qwen_reading_ui::c0_recorder_owner_tests::start(&mut d, case);
        let controller = d.restore_runtime_snapshot().controller;
        app.qwen_dialog = Some(d);
        let progress = serde_json::to_vec(&app.progress).unwrap();
        let ink = app.ink.strokes.clone();
        let disk = tree(&root);
        let epoch = e.snapshot().epoch;
        let calls = p.calls();
        for _ in 0..4 {
            let s = app.observe_restore_runtime();
            assert!(matches!(s.decision, RestoreRuntimeDecision::Blocked));
            assert!(s.unknown_reasons.is_empty());
            assert!(!s.busy_reasons.is_empty());
            assert!(s.qwen.unwrap().recorder_identity.as_ref() == Some(&w.identity()));
        }
        assert_eq!(serde_json::to_vec(&app.progress).unwrap(), progress);
        assert_eq!(app.ink.strokes, ink);
        assert_eq!(tree(&root), disk);
        assert!(
            app.qwen_dialog
                .as_ref()
                .unwrap()
                .restore_runtime_snapshot()
                .controller
                == controller
        );
        assert_eq!(e.snapshot().epoch, epoch);
        assert_eq!(p.calls(), calls);
        app.qwen_dialog.take().unwrap().close();
        drop(app);
        drop(cleanup);
    }
}

#[cfg(test)]
pub(super) mod c0_speaker_evidence_tests {
    use super::super::qwen_reading_ui::{c0_qwen_owner_tests as qwen, c0_speaker_owner_tests};
    use super::*;
    use crate::media::c0_speaker_tests::{synthetic, Case, Fault};
    use crate::media::{SpeakerAttempt, SpeakerIdentity};
    pub(crate) struct Probe {
        pub(crate) quiesced: bool,
    }
    pub(crate) fn record(e: &RestoreRuntimeEvidence, id: &SpeakerIdentity) -> Probe {
        let s = e.snapshot();
        Probe {
            quiesced: s
                .speakers
                .get(id)
                .expect("real registered identity")
                .quiesced,
        }
    }
    pub(crate) fn contains(e: &RestoreRuntimeEvidence, id: &SpeakerIdentity) -> bool {
        e.snapshot().speakers.contains_key(id)
    }
    #[test]
    fn s03_release_retirement_both_orders_require_both_proofs() {
        for release_first in [true, false] {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let c = d.restore_runtime_snapshot().controller;
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let id = w.identity();
            e.register_speaker(c.owner(), c.generation(), w);
            let s = synthetic(
                a,
                &c0_speaker_owner_tests::audio_bytes(),
                1.,
                Case::default(),
            )
            .unwrap();
            e.note_qwen_transition(c.owner(), RuntimeTransition::SpeakerStarted(id.clone()));
            if !release_first {
                e.retire_speaker(c.owner(), &id);
                e.collect_finished();
                assert!(!record(&e, &id).quiesced);
            }
            s.stop_and_release().unwrap();
            if release_first {
                e.collect_finished();
                assert!(!record(&e, &id).quiesced);
                e.retire_speaker(c.owner(), &id);
            }
            e.collect_finished();
            assert!(record(&e, &id).quiesced);
            let epoch = e.snapshot().epoch;
            e.retire_speaker(c.owner(), &id);
            e.collect_finished();
            assert_eq!(e.snapshot().epoch, epoch);
        }
    }
    #[test]
    fn s03_stop_failure_then_successful_close_never_quiesces() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let c = d.restore_runtime_snapshot().controller;
        let a = SpeakerAttempt::new();
        let w = a.witness();
        let id = w.identity();
        e.register_speaker(c.owner(), c.generation(), w.clone());
        let case = Case::default();
        let p = case.probe.clone();
        let s = synthetic(a, &c0_speaker_owner_tests::audio_bytes(), 1., case).unwrap();
        e.note_qwen_transition(c.owner(), RuntimeTransition::SpeakerStarted(id.clone()));
        *p.fault.lock().unwrap() = Fault::Pause;
        assert!(s.stop_and_release().is_err());
        e.retire_speaker(c.owner(), &id);
        for _ in 0..3 {
            e.collect_finished();
            assert!(!record(&e, &id).quiesced);
        }
        assert_eq!(w.observation().stop, crate::media::SpeakerStop::Failed);
        assert_eq!(w.observation().player, crate::media::SpeakerPlayer::Closed);
    }

    #[test]
    fn s03_wrong_key_owner_duplicate_and_generation_are_sticky_loss() {
        for fault in 0..5 {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let c = d.restore_runtime_snapshot().controller;
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let id = w.identity();
            if fault == 4 {
                e.register_speaker(c.owner(), c.generation() + 1, w.clone());
            } else {
                e.register_speaker(c.owner(), c.generation(), w.clone());
                match fault {
                    0 => e.retire_speaker(c.owner(), &SpeakerAttempt::new().identity()),
                    1 => e.retire_speaker(u64::MAX, &id),
                    2 => e.register_speaker(c.owner(), c.generation(), w.clone()),
                    _ => e.note_qwen_transition(
                        c.owner(),
                        RuntimeTransition::SpeakerStarted(SpeakerAttempt::new().identity()),
                    ),
                }
            }
            assert!(e.snapshot().coverage_lost, "fault {fault}");
            let s = synthetic(
                a,
                &c0_speaker_owner_tests::audio_bytes(),
                1.,
                Case::default(),
            )
            .unwrap();
            s.stop_and_release().unwrap();
            e.retire_speaker(c.owner(), &id);
            e.collect_finished();
            assert!(
                e.snapshot().coverage_lost,
                "normal release cannot repair fault {fault}"
            );
            if matches!(fault, 1 | 2) {
                assert!(!record(&e, &id).quiesced);
            }
        }
    }

    #[test]
    fn s03_read_collector_conflicts_retry_but_lost_retirement_stays_unknown() {
        for lost_transition in [false, true] {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let d = qwen::bound(e.clone());
            let c = d.restore_runtime_snapshot().controller;
            let a = SpeakerAttempt::new();
            let w = a.witness();
            let id = w.identity();
            e.register_speaker(c.owner(), c.generation(), w);
            let s = synthetic(
                a,
                &c0_speaker_owner_tests::audio_bytes(),
                1.,
                Case::default(),
            )
            .unwrap();
            e.note_qwen_transition(c.owner(), RuntimeTransition::SpeakerStarted(id.clone()));
            s.stop_and_release().unwrap();
            if !lost_transition {
                e.retire_speaker(c.owner(), &id);
            }
            let epoch = e.snapshot().epoch;
            {
                let _held = e.state.borrow_mut();
                assert!(e.snapshot().coverage_lost);
                e.collect_finished();
                if lost_transition {
                    e.retire_speaker(c.owner(), &id);
                }
            }
            assert_eq!(e.snapshot().epoch, epoch);
            assert!(e.state.borrow().speaker_witnesses.contains_key(&id));
            assert_eq!(e.snapshot().coverage_lost, lost_transition);
            e.collect_finished();
            if lost_transition {
                assert!(e.snapshot().coverage_lost);
                assert!(!record(&e, &id).quiesced);
            } else {
                assert!(record(&e, &id).quiesced);
                assert!(!e.state.borrow().speaker_witnesses.contains_key(&id));
            }
        }
    }

    #[test]
    fn s03_epoch_overflow_cannot_confirm_or_remove_release_evidence() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let c = d.restore_runtime_snapshot().controller;
        let a = SpeakerAttempt::new();
        let w = a.witness();
        let id = w.identity();
        e.register_speaker(c.owner(), c.generation(), w);
        let s = synthetic(
            a,
            &c0_speaker_owner_tests::audio_bytes(),
            1.,
            Case::default(),
        )
        .unwrap();
        e.note_qwen_transition(c.owner(), RuntimeTransition::SpeakerStarted(id.clone()));
        s.stop_and_release().unwrap();
        e.retire_speaker(c.owner(), &id);
        e.state.borrow_mut().epoch = u64::MAX;
        e.collect_finished();
        let snapshot = e.snapshot();
        assert!(snapshot.coverage_lost);
        assert!(!snapshot.speakers[&id].collected);
        assert!(!snapshot.speakers[&id].quiesced);
        assert!(e.state.borrow().speaker_witnesses.contains_key(&id));
    }

    #[test]
    fn s03_speaker_completion_preserves_recorder_loss_and_decoder_unknown() {
        use super::super::qwen_reading_ui::c0_audio_load_owner_tests::{wait, Files};
        let mut files = Files::new();
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let c = d.restore_runtime_snapshot().controller;
        let job = files.job();
        let load = job.runtime_witness();
        e.register_audio_load(c.owner(), c.generation(), load.clone());
        e.note_qwen_transition(
            c.owner(),
            RuntimeTransition::MediaOwnerChanged {
                kind: MediaOwnerKind::Recorder,
                present: false,
                lost: true,
            },
        );
        drop(job);
        e.note_audio_load(c.owner(), &load.identity(), AudioLoadDisposition::Discarded);
        wait(&load);
        e.collect_finished();
        super::h_d_unproven_fixture::freeze_unproven_decoder(&e, &load.identity());
        let a = SpeakerAttempt::new();
        let w = a.witness();
        let id = w.identity();
        e.register_speaker(c.owner(), c.generation(), w);
        let s = synthetic(
            a,
            &c0_speaker_owner_tests::audio_bytes(),
            1.,
            Case::default(),
        )
        .unwrap();
        e.note_qwen_transition(c.owner(), RuntimeTransition::SpeakerStarted(id.clone()));
        s.stop_and_release().unwrap();
        e.retire_speaker(c.owner(), &id);
        e.collect_finished();
        assert!(record(&e, &id).quiesced);
        let snapshot = e.snapshot();
        assert!(snapshot.owners[&c.owner()].media_owner_lost[0]);
        assert!(snapshot.audio_loads[&load.identity()].quiesced);
        assert!(snapshot.audio_loads[&load.identity()].decoder_stop_unobserved);
        drop(d);
        e.collect_finished();
        assert!(!matches!(
            e.snapshot().owners[&c.owner()].lifecycle,
            RuntimeOwnerState::Quiesced
        ));
    }
}

// Parent-approved preservation fixture for d04/r03/s03; NOT proof that a real child wait failed.
#[cfg(test)]
mod h_d_unproven_fixture {
    use super::*;

    pub(super) fn freeze_unproven_decoder(e: &RestoreRuntimeEvidence, id: &AudioLoadIdentity) {
        // Caller has already completed/discarded the real load and collected D.
        // The fixture represents a frozen historical record whose decoder evidence is absent.
        let mut state = e.state.borrow_mut();
        assert!(!state.audio_load_witnesses.contains_key(id));
        let r = state
            .audio_loads
            .get_mut(id)
            .expect("fixture: same registered load");
        assert!(r.thread_state == AudioLoadThreadState::Finished);
        assert!(r.thread_collected && r.quiesced && !r.lost);
        assert!(r.disposition.terminal());
        assert!(r.disposition.accepts_receiver(r.receiver_state));
        assert!(
            r.witness.is_none(),
            "fixture must not race a subsequent live sample"
        );
        r.decoder_stop_unobserved = true;
    }
}

#[cfg(test)]
mod h_q_runtime_key_tests {
    use super::super::qwen_reading_ui::c0_qwen_owner_tests as qwen;
    use super::*;
    use std::time::{Duration, Instant};

    fn finished_handle() -> std::thread::JoinHandle<()> {
        let h = std::thread::spawn(|| {});
        let until = Instant::now() + Duration::from_secs(5);
        while !h.is_finished() {
            assert!(Instant::now() < until, "fixture: local release thread");
            std::thread::yield_now();
        }
        h
    }

    #[test]
    fn h_q_wrong_key_owner_or_duplicate_registration_cannot_supply_runtime_ack() {
        for fault in 0..3 {
            let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
            let a = qwen::bound(e.clone());
            let b = qwen::bound(e.clone());
            let aid = a.restore_runtime_snapshot().controller.owner();
            let bid = b.restore_runtime_snapshot().controller.owner();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let key = RuntimeIdentity::for_runtime(&runtime);
            e.note_qwen_transition(aid, RuntimeTransition::RuntimeStarted(key.clone()));
            let mut first = qwen::dto(&a);
            first.runtime_present = true;
            first.runtime_identity = Some(key.clone());
            e.retire_qwen(&first);
            match fault {
                0 => e.retire_runtime(aid, &RuntimeIdentity::new(), finished_handle()),
                1 => e.retire_runtime(bid, &key, finished_handle()),
                _ => e.note_qwen_transition(aid, RuntimeTransition::RuntimeStarted(key.clone())),
            }
            let affected = if fault == 1 { bid } else { aid };
            assert!(
                e.snapshot().owners[&affected].runtime_shutdown_unobserved,
                "fault {fault} must be sticky runtime evidence loss"
            );
            e.collect_finished();
            let s = e.snapshot();
            assert!(s.owners[&aid].runtime_identity.as_ref() == Some(&key));
            assert!(!s.owners[&aid].runtime_stopped);
            assert!(s.owners[&affected].runtime_shutdown_unobserved);
            // A correct late release cannot erase the already-recorded mismatch.
            e.retire_runtime(aid, &key, finished_handle());
            e.collect_finished();
            assert!(e.snapshot().owners[&affected].runtime_shutdown_unobserved);
            drop(runtime);
        }
    }

    #[test]
    fn h_q_release_join_is_collected_once_and_observation_never_joins() {
        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(e.clone());
        let owner = d.restore_runtime_snapshot().controller.owner();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let key = RuntimeIdentity::for_runtime(&runtime);
        e.note_qwen_transition(owner, RuntimeTransition::RuntimeStarted(key.clone()));
        let mut first = qwen::dto(&d);
        first.runtime_present = true;
        first.runtime_identity = Some(key.clone());
        e.retire_qwen(&first);
        let release = std::thread::spawn(move || drop(runtime));
        let until = Instant::now() + Duration::from_secs(5);
        while !release.is_finished() {
            assert!(Instant::now() < until, "fixture: runtime release thread");
            std::thread::yield_now();
        }
        e.retire_runtime(owner, &key, release);
        let epoch = e.snapshot().epoch;
        for _ in 0..3 {
            assert!(!e.snapshot().owners[&owner].runtime_stopped);
            assert!(e.state.borrow().runtime_releases.contains_key(&owner));
        }
        assert_eq!(e.snapshot().epoch, epoch);
        e.collect_finished();
        assert!(e.snapshot().owners[&owner].runtime_stopped);
        assert!(!e.state.borrow().runtime_releases.contains_key(&owner));
        let after = e.snapshot().epoch;
        assert!(after > epoch);
        e.collect_finished();
        assert_eq!(e.snapshot().epoch, after);
        assert!(
            e.snapshot().owners[&owner].lifecycle != RuntimeOwnerState::Quiesced,
            "runtime release does not revoke a still-live dialog"
        );
    }

    #[test]
    fn h_q_completed_recorder_contradiction_is_unknown_not_retiring() {
        use super::super::qwen_reading_ui::{c0_recorder_owner_tests, QwenAction};
        use crate::media::c0_recorder_tests::Case;

        let e = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = qwen::bound(e.clone());
        let owner = d.restore_runtime_snapshot().controller.owner();
        let witness = c0_recorder_owner_tests::start(&mut d, Case::default());
        let id = witness.identity();
        let ctx = egui::Context::default();
        d.dispatch_frame(&[QwenAction::FinishRecording], &ctx);
        e.collect_finished();
        let completed = e.snapshot();
        let recorded = &completed.recorders[&id];
        assert!(recorded.outcome == RecorderOutcome::Captured);
        assert!(recorded.release == RecorderRelease::DropReturned);
        assert!(recorded.disposition == RecorderDisposition::Adopted);
        assert!(recorded.collected && recorded.quiesced && !recorded.lost);
        assert!(
            !completed.coverage_lost,
            "fixture: normal recording completion"
        );

        // Only the announced, explicit close disposes this test's captured PCM.
        assert!(d.dispatch_frame(&[QwenAction::Close], &ctx));
        drop(d);
        e.collect_finished();
        let before = e.snapshot();
        assert!(before.owners[&owner].adoption_revoked);
        assert!(before.owners[&owner].lifecycle == RuntimeOwnerState::Quiesced);
        assert!(before.recorders[&id].quiesced);
        assert!(!e.state.borrow().recorder_witnesses.contains_key(&id));
        let first = before.owners[&owner].retirement.clone().unwrap();
        assert!(first.explicit_discard && first.has_raw_audio);

        // A delayed Active notification contradicts the same key's finalized Adopted state.
        // Inject at the transition entry, not by changing a stored loss/lifecycle flag.
        e.note_recorder(owner, &id, RecorderDisposition::Active);
        for _ in 0..2 {
            let after = e.snapshot();
            assert!(after.coverage_lost);
            assert!(after.recorders[&id].lost);
            assert!(!after.recorders[&id].quiesced);
            assert!(after.recorders[&id].collected);
            assert!(after.recorders[&id].outcome == RecorderOutcome::Captured);
            assert!(after.recorders[&id].disposition == RecorderDisposition::Adopted);
            assert!(
                after.owners[&owner].lifecycle == RuntimeOwnerState::Unknown,
                "evidence contradiction is Unknown; Retiring would misreport it as pending cleanup"
            );
            assert!(after.owners[&owner].retirement.as_ref() == Some(&first));
            assert!(!e.state.borrow().recorder_witnesses.contains_key(&id));
            e.collect_finished();
        }
    }
}

#[cfg(test)]
mod hw_evidence_tests {
    use super::*;
    fn collect_empty(e: &RestoreRuntimeEvidence) {
        let until = Instant::now() + Duration::from_secs(3);
        while e.test_host_workers().0 != 0 {
            assert!(Instant::now() < until);
            e.collect_finished();
            std::thread::yield_now();
        }
    }
    #[test]
    fn hw_equal_worker_counts_and_idle_aba_have_distinct_epochs() {
        let e = RestoreRuntimeEvidence::new_qwen_scope();
        let initial = e.snapshot().epoch;
        let mut starts = Vec::new();
        for _ in 0..2 {
            let (release, held) = std::sync::mpsc::channel();
            e.test_hold_host_worker(held);
            e.spawn_host_worker(|| {}).unwrap();
            assert_eq!(e.test_host_workers(), (1, false));
            starts.push(e.snapshot().epoch);
            release.send(()).unwrap();
            collect_empty(&e);
            assert_eq!(e.test_host_workers(), (0, false));
            assert!(e.snapshot().epoch > *starts.last().unwrap());
        }
        assert!(starts[0] > initial);
        assert!(starts[1] > starts[0]);
        assert!(e.snapshot().epoch > starts[1]);
    }
    #[test]
    fn hw_read_conflict_is_retryable_but_lost_start_is_sticky() {
        let e = RestoreRuntimeEvidence::new_qwen_scope();
        let initial = e.snapshot().epoch;
        {
            let _held = e.state.borrow_mut();
            assert!(e.snapshot().coverage_lost);
        }
        assert!(!e.snapshot().coverage_lost);
        assert_eq!(e.snapshot().epoch, initial);
        {
            let _held = e.state.borrow_mut();
            assert!(e
                .spawn_host_worker(|| panic!("unregistered closure must not run"))
                .is_err());
        }
        assert!(e.snapshot().coverage_lost);
        e.host_transition();
        e.collect_finished();
        assert!(e.snapshot().coverage_lost);
    }
    #[test]
    fn hw_overflow_rejects_start_without_executing_work_or_resetting_loss() {
        let e = RestoreRuntimeEvidence::new_qwen_scope();
        e.state.borrow_mut().epoch = u64::MAX - 1;
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let capture = ran.clone();
        assert!(e
            .spawn_host_worker(move || capture.store(true, std::sync::atomic::Ordering::SeqCst))
            .is_err());
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
        assert!(e.snapshot().coverage_lost);
        assert_eq!(e.test_host_workers().0, 0);
        e.host_transition();
        e.collect_finished();
        assert_eq!(e.snapshot().epoch, u64::MAX);
        assert!(e.snapshot().coverage_lost);
    }
}

// Independent C0-02/04/05 expectations; no production state repair.
#[cfg(test)]
mod h_a_acceptance_tests {
    use super::super::{harness_tests, qwen_reading_ui::c0_qwen_owner_tests as qwen};
    use super::*;

    #[test]
    fn h_r_unregistered_recorder_removal_keeps_sticky_loss() {
        use crate::media::{
            c0_recorder_tests::{synthetic, Case},
            RecorderAttempt,
        };
        let mut f = Fixture::new();
        f.1.recorder = Some(synthetic(RecorderAttempt::new(), Case::default()).unwrap());
        c0_evidence_tests::observe_unknown(&f.1);
        f.1.cancel_recording();
        assert!(f.1.recorder.is_none());
        c0_evidence_tests::observe_unknown(&f.1);
        f.1.start_host_recording_with(None, |a| synthetic(a, Case::default()));
        f.1.cancel_recording();
        harness_tests::frame(&f.0, &mut f.1, false);
        c0_evidence_tests::observe_unknown(&f.1);
    }

    struct Fixture(egui::Context, WordApp, std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let (ctx, app, root) = harness_tests::fixture();
            Self(ctx, app, root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.1.qwen_dialog = None;
            drop(self.1.storage.take());
            std::fs::remove_dir_all(&self.2).expect("isolated fixture cleanup");
        }
    }
    fn ready(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(
            matches!(s.decision, RestoreRuntimeDecision::Ready),
            "busy={:?}, unsaved={:?}, unknown={:?}",
            s.busy_reasons,
            s.unsaved_reasons,
            s.unknown_reasons
        );
        assert!(
            s.busy_reasons.is_empty()
                && s.unsaved_reasons.is_empty()
                && s.unknown_reasons.is_empty()
        );
    }
    fn blocked(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(
            matches!(s.decision, RestoreRuntimeDecision::Blocked),
            "busy={:?}, unsaved={:?}, unknown={:?}",
            s.busy_reasons,
            s.unsaved_reasons,
            s.unknown_reasons
        );
        assert!(s.unknown_reasons.is_empty());
        assert!(!s.busy_reasons.is_empty() || !s.unsaved_reasons.is_empty());
    }
    #[test]
    fn h_a_real_constructor_and_unchanged_settings_are_ready() {
        let mut f = Fixture::new();
        assert!(f.1.dirty && f.1.study_focus_pending);
        ready(&f.1);
        let before = f.1.restore_runtime_evidence.snapshot().epoch;
        f.1.begin_settings_edit();
        assert!(!f.1.settings_changed());
        for _ in 0..3 {
            ready(&f.1);
        }
        assert_eq!(f.1.restore_runtime_evidence.snapshot().epoch, before);
    }
    #[test]
    fn h_a_preserved_progress_drafts_are_not_volatile_editor_inputs() {
        let mut f = Fixture::new();
        f.1.progress.chats[0].draft = "preserved conversation draft".into();
        f.1.progress
            .japanese_drafts
            .insert("test".into(), "保全対象".into());
        let value = serde_json::to_value(&f.1.progress).unwrap();
        ready(&f.1);
        assert_eq!(serde_json::to_value(&f.1.progress).unwrap(), value);
    }
    #[test]
    fn h_a_each_volatile_text_is_blocked_without_session() {
        for field in 0..7 {
            let mut f = Fixture::new();
            assert!(f.1.session.is_none());
            let text = match field {
                0 => &mut f.1.answer,
                1 => &mut f.1.draft_text,
                2 => &mut f.1.material_base,
                3 => &mut f.1.provided_words,
                4 => &mut f.1.replacement_phrase,
                5 => &mut f.1.replacement_meaning,
                _ => &mut f.1.replacement_conditions,
            };
            *text = "保存されない入力".into();
            let epoch = f.1.restore_runtime_evidence.snapshot().epoch;
            for _ in 0..3 {
                blocked(&f.1);
            }
            let text = match field {
                0 => &f.1.answer,
                1 => &f.1.draft_text,
                2 => &f.1.material_base,
                3 => &f.1.provided_words,
                4 => &f.1.replacement_phrase,
                5 => &f.1.replacement_meaning,
                _ => &f.1.replacement_conditions,
            };
            assert_eq!(text, "保存されない入力");
            assert_eq!(f.1.restore_runtime_evidence.snapshot().epoch, epoch);
        }
    }
    #[test]
    fn h_a_one_ink_point_and_unfrozen_annotation_point_are_not_empty() {
        for annotation in [false, true] {
            let mut f = Fixture::new();
            f.1.ink.strokes = vec![vec![]];
            f.1.annotation.strokes = vec![vec![]];
            ready(&f.1);
            if annotation {
                f.1.annotation.strokes.push(vec![[0.25, 0.5]]);
            } else {
                f.1.ink.strokes.push(vec![[0.25, 0.5]]);
            }
            assert!(!f.1.annotation.frozen() && f.1.annotation.text.is_empty());
            let ink = f.1.ink.strokes.clone();
            let strokes = f.1.annotation.strokes.clone();
            for _ in 0..3 {
                blocked(&f.1);
            }
            assert_eq!(f.1.ink.strokes, ink);
            assert_eq!(f.1.annotation.strokes, strokes);
        }
    }
    #[test]
    fn h_a_empty_owner_requires_real_frame_collection() {
        let mut f = Fixture::new();
        let evidence = f.1.restore_runtime_evidence.clone();
        f.1.qwen_dialog = Some(qwen::bound(evidence.clone()));
        blocked(&f.1);
        f.1.qwen_dialog = None;
        let before = c0_evidence_tests::probe(&evidence);
        for _ in 0..3 {
            blocked(&f.1);
        }
        assert_eq!(c0_evidence_tests::probe(&evidence), before);
        harness_tests::frame(&f.0, &mut f.1, false);
        ready(&f.1);
        assert!(c0_evidence_tests::probe(&evidence).epoch > before.epoch);
    }
    #[test]
    fn h_a_busy_and_actual_unregistered_owner_loss_keep_both_reasons() {
        let mut f = Fixture::new();
        f.1.batch_running = true;
        f.1.qwen_dialog = Some(qwen::unbound());
        let before = c0_evidence_tests::probe(&f.1.restore_runtime_evidence);
        for _ in 0..3 {
            c0_evidence_tests::observe_busy_and_unknown(&f.1);
        }
        assert_eq!(
            c0_evidence_tests::probe(&f.1.restore_runtime_evidence),
            before
        );
        assert!(f.1.batch_running && f.1.qwen_dialog.is_some());
    }
    #[test]
    fn h_a_ready_stamp_rejects_other_scope_and_real_owner_aba() {
        let mut f = Fixture::new();
        let other = Fixture::new();
        ready(&f.1);
        ready(&other.1);
        let before = f.1.observe_restore_runtime();
        assert!(before.same_ready_state(&f.1.observe_restore_runtime()));
        assert!(!before.same_ready_state(&other.1.observe_restore_runtime()));
        f.1.qwen_dialog = Some(qwen::bound(f.1.restore_runtime_evidence.clone()));
        f.1.qwen_dialog = None;
        harness_tests::frame(&f.0, &mut f.1, false);
        ready(&f.1);
        assert!(!before.same_ready_state(&f.1.observe_restore_runtime()));
    }
    #[test]
    fn h_r_explicit_cancel_waits_for_each_old_callback_before_ready() {
        use crate::media::c0_recorder_tests::{synthetic, Case};
        for guard in [0, 1] {
            let mut f = Fixture::new();
            let case = Case {
                hold_guard: Some(guard),
                ..Case::default()
            };
            let probe = case.probe.clone();
            let mut id = None;
            f.1.start_host_recording_with(None, |a| {
                id = Some(a.witness().identity());
                synthetic(a, case)
            });
            let id = id.unwrap();
            blocked(&f.1);
            f.1.cancel_recording();
            assert!(f.1.recorder.is_none() && f.1.wav.is_none());
            harness_tests::frame(&f.0, &mut f.1, false);
            blocked(&f.1);
            assert!(
                !f.1.restore_runtime_evidence
                    .snapshot()
                    .recorders
                    .get(&id)
                    .unwrap()
                    .quiesced
            );
            probe.release();
            // Read-only observation cannot collect a newly released guard.
            blocked(&f.1);
            harness_tests::frame(&f.0, &mut f.1, false);
            assert!(
                f.1.restore_runtime_evidence
                    .snapshot()
                    .recorders
                    .get(&id)
                    .unwrap()
                    .quiesced
            );
            ready(&f.1);
        }
    }
}

#[cfg(test)]
mod bu_tests;
