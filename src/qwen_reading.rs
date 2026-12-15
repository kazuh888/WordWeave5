//! Host-owned reading practice. No teaching data, recordings, or results are persisted here.
use qwen_audio::{
    evaluate, ApiHost, ApiKey, AudioInfo, AudioInput, Connection, CredentialStore, ErrorCode,
    EvaluationResult, EvaluationSnapshot, ProviderRequest, ReferenceText, SafeError,
    SendDisposition, Transport, TransportFailure, TransportFuture, REQUESTED_EFFORT,
    REQUESTED_MODEL,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc, Arc, Mutex,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

#[cfg(not(feature = "early-trial"))]
pub mod saved;

#[cfg(not(feature = "early-trial"))]
pub const WORDWEAVE_QWEN_CREDENTIAL_TARGET: &str = "WordWeave5.QwenReading.Connection.v1";
#[cfg(feature = "early-trial")]
pub const WORDWEAVE_QWEN_CREDENTIAL_TARGET: &str =
    "WordWeave5.EarlyTrial.QwenReading.Connection.v1";

#[cfg(test)]
mod early_trial_startup_tests {
    #[test]
    fn et02_credential_target_matches_independent_feature_literal() {
        #[cfg(feature = "early-trial")]
        let expected = "WordWeave5.EarlyTrial.QwenReading.Connection.v1";
        #[cfg(not(feature = "early-trial"))]
        let expected = "WordWeave5.QwenReading.Connection.v1";
        assert_eq!(super::WORDWEAVE_QWEN_CREDENTIAL_TARGET, expected);
    }
}

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
fn local(code: ErrorCode) -> SafeError {
    SafeError::new(code, SendDisposition::NotSent)
}

pub struct ReadingTarget {
    id: String,
    _version: Vec<u8>,
    reference: ReferenceText,
}
impl ReadingTarget {
    pub fn new(id: String, version: Vec<u8>, reference: String) -> Result<Self, SafeError> {
        Ok(Self {
            id,
            _version: version,
            reference: ReferenceText::new(reference)?,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedId {
    owner: u64,
    generation: u64,
    serial: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadingPhase {
    Input,
    Confirming,
    Running,
    Completed,
    Failed,
    Cancelled,
    Invalidated,
    Closed,
}
#[derive(Clone, Debug)]
pub struct PreparedPreview {
    pub id: PreparedId,
    pub audio_label: String,
    pub audio_info: AudioInfo,
    pub audio_format: &'static str,
    pub reference: String,
    pub host: String,
    pub requested_model: &'static str,
    pub requested_effort: &'static str,
    pub purpose: &'static str,
    pub recipient: &'static str,
}
pub struct ReadingView {
    pub phase: ReadingPhase,
    pub target_id: String,
    pub audio_info: Option<AudioInfo>,
    pub audio_format: Option<&'static str>,
    pub preview: Option<PreparedPreview>,
    pub result: Option<EvaluationResult>,
    pub error: Option<SafeError>,
    pub disposition: SendDisposition,
}
pub struct SettingsView {
    pub host: String,
    pub credential_present: bool,
}
struct SettingsDraft {
    host: String,
    key: Option<Zeroizing<String>>,
}
struct Prepared {
    snapshot: EvaluationSnapshot,
    preview: PreparedPreview,
}
#[derive(Default)]
struct SendGate {
    cancelled: bool,
    started: bool,
}
struct GatedTransport {
    inner: Arc<dyn Transport>,
    gate: Arc<Mutex<SendGate>>,
}
impl Transport for GatedTransport {
    fn send<'a>(&'a self, request: ProviderRequest) -> TransportFuture<'a> {
        // Start and cancellation share one linearization point. Never hold this lock across await.
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if gate.cancelled || gate.started {
            return Box::pin(async { Err(TransportFailure::Network) });
        }
        gate.started = true;
        drop(gate);
        self.inner.send(request)
    }
}
struct Worker {
    generation: u64,
    token: CancellationToken,
    gate: Arc<Mutex<SendGate>>,
    receiver: mpsc::Receiver<Result<EvaluationResult, SafeError>>,
    handle: JoinHandle<()>,
}
/// Read-only controller observation; it does not authorize restoration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingRuntimeSnapshot {
    owner: u64,
    generation: u64,
    serial: u64,
    phase: ReadingPhase,
    worker_present: bool,
    worker_finished: Option<bool>,
    reaper_count: usize,
    unfinished_reapers: usize,
    has_audio: bool,
    has_prepared: bool,
    has_result: bool,
    has_settings_draft: bool,
}
impl ReadingRuntimeSnapshot {
    pub fn owner(&self) -> u64 {
        self.owner
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn serial(&self) -> u64 {
        self.serial
    }
    pub fn phase(&self) -> ReadingPhase {
        self.phase
    }
    pub fn worker_present(&self) -> bool {
        self.worker_present
    }
    pub fn worker_finished(&self) -> Option<bool> {
        self.worker_finished
    }
    pub fn reaper_count(&self) -> usize {
        self.reaper_count
    }
    pub fn unfinished_reapers(&self) -> usize {
        self.unfinished_reapers
    }
    pub fn has_audio(&self) -> bool {
        self.has_audio
    }
    pub fn has_prepared(&self) -> bool {
        self.has_prepared
    }
    pub fn has_result(&self) -> bool {
        self.has_result
    }
    pub fn has_settings_draft(&self) -> bool {
        self.has_settings_draft
    }
}

struct ReadingRetirementEvidence {
    owner: u64,
    generation: AtomicU64,
    lost: AtomicBool,
    state: Mutex<ReadingRetirementCustody>,
}
struct ReadingRetirementCustody {
    owner_alive: bool,
    reapers: Vec<JoinHandle<()>>,
}

pub struct ReadingRuntimeWitness {
    evidence: Arc<ReadingRetirementEvidence>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadingRetirementState {
    OwnerAlive,
    TasksPending,
    TasksFinished,
    Unknown,
}
#[derive(Clone, Copy)]
pub struct ReadingRetirementSnapshot {
    owner: u64,
    generation: u64,
    state: ReadingRetirementState,
}
impl ReadingRetirementSnapshot {
    pub fn owner(&self) -> u64 {
        self.owner
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn state(&self) -> ReadingRetirementState {
        self.state
    }
}
impl ReadingRuntimeWitness {
    pub fn snapshot(&self) -> ReadingRetirementSnapshot {
        let (generation, state) = match self.evidence.state.try_lock() {
            Ok(custody) => {
                // Read the final generation under the same lock as transferred
                // custody, so completion cannot be paired with a pre-Drop stamp.
                let generation = self.evidence.generation.load(Ordering::Acquire);
                let state = if self.evidence.lost.load(Ordering::Acquire) || generation == u64::MAX
                {
                    ReadingRetirementState::Unknown
                } else if custody.owner_alive {
                    ReadingRetirementState::OwnerAlive
                } else if custody.reapers.iter().any(|handle| !handle.is_finished()) {
                    ReadingRetirementState::TasksPending
                } else {
                    ReadingRetirementState::TasksFinished
                };
                (generation, state)
            }
            Err(_) => (
                self.evidence.generation.load(Ordering::Acquire),
                ReadingRetirementState::Unknown,
            ),
        };
        ReadingRetirementSnapshot {
            owner: self.evidence.owner,
            generation,
            state,
        }
    }
}
impl ReadingController {
    pub fn runtime_snapshot(&self) -> ReadingRuntimeSnapshot {
        ReadingRuntimeSnapshot {
            owner: self.owner,
            generation: self.generation,
            serial: self.serial,
            phase: self.phase,
            worker_present: self.worker.is_some(),
            worker_finished: self.worker.as_ref().map(|w| w.handle.is_finished()),
            reaper_count: self.reapers.len(),
            unfinished_reapers: self.reapers.iter().filter(|h| !h.is_finished()).count(),
            has_audio: self.audio.is_some(),
            has_prepared: self.prepared.is_some(),
            has_result: self.result.is_some(),
            has_settings_draft: self.draft.is_some(),
        }
    }
    pub fn runtime_witness(&self) -> ReadingRuntimeWitness {
        ReadingRuntimeWitness {
            evidence: self.retirement_evidence.clone(),
        }
    }
}

pub struct ReadingController {
    retirement_evidence: Arc<ReadingRetirementEvidence>,
    target: ReadingTarget,
    owner: u64,
    generation: u64,
    serial: u64,
    phase: ReadingPhase,
    store: Arc<dyn CredentialStore>,
    transport: Option<Arc<dyn Transport>>,
    connection: Option<Connection>,
    audio: Option<AudioInput>,
    audio_label: String,
    prepared: Option<Prepared>,
    draft: Option<SettingsDraft>,
    worker: Option<Worker>,
    reapers: Vec<JoinHandle<()>>,
    result: Option<EvaluationResult>,
    error: Option<SafeError>,
    disposition: SendDisposition,
}
impl ReadingController {
    pub fn new(
        target: ReadingTarget,
        store: Arc<dyn CredentialStore>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, SafeError> {
        Self::with_transport(target, store, Some(transport))
    }

    /// A missing HTTP client still permits local validation and playback.
    pub fn with_transport(
        target: ReadingTarget,
        store: Arc<dyn CredentialStore>,
        transport: Option<Arc<dyn Transport>>,
    ) -> Result<Self, SafeError> {
        let owner = NEXT_OWNER
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| local(ErrorCode::InvalidState))?;
        let (connection, error) = match store.load() {
            Ok(c) => (c, None),
            Err(e) => (None, Some(e)),
        };
        Ok(Self {
            retirement_evidence: Arc::new(ReadingRetirementEvidence {
                owner,
                generation: AtomicU64::new(1),
                lost: AtomicBool::new(false),
                state: Mutex::new(ReadingRetirementCustody {
                    owner_alive: true,
                    reapers: Vec::new(),
                }),
            }),
            target,
            owner,
            generation: 1,
            serial: 0,
            phase: ReadingPhase::Input,
            store,
            transport,
            connection,
            audio: None,
            audio_label: String::new(),
            prepared: None,
            draft: None,
            worker: None,
            reapers: Vec::new(),
            result: None,
            error,
            disposition: SendDisposition::NotSent,
        })
    }
    pub fn selected_audio(&self) -> Option<AudioInput> {
        self.editable().ok()?;
        self.audio.clone()
    }

    pub fn view(&self) -> ReadingView {
        ReadingView {
            phase: self.phase,
            target_id: self.target.id.clone(),
            audio_info: self.audio.as_ref().map(|a| a.info().clone()),
            audio_format: self.audio.as_ref().map(|a| a.wire_format()),
            preview: self.prepared.as_ref().map(|p| p.preview.clone()),
            result: self.result.clone(),
            error: self.error.clone(),
            disposition: self.disposition,
        }
    }
    fn editable(&self) -> Result<(), SafeError> {
        match self.phase {
            ReadingPhase::Input | ReadingPhase::Confirming => Ok(()),
            ReadingPhase::Running => Err(local(ErrorCode::Busy)),
            _ => Err(local(ErrorCode::InvalidState)),
        }
    }
    fn advance(&mut self) -> Result<(), SafeError> {
        if let Some(n) = self.generation.checked_add(1) {
            self.generation = n;
            self.retirement_evidence
                .generation
                .store(n, Ordering::Release);
            Ok(())
        } else {
            self.invalidate_target();
            Err(local(ErrorCode::InvalidState))
        }
    }
    pub fn clear_audio(&mut self) -> Result<(), SafeError> {
        self.editable()?;
        self.advance()?;
        self.audio = None;
        self.audio_label.clear();
        self.prepared = None;
        self.result = None;
        self.error = None;
        self.disposition = SendDisposition::NotSent;
        self.phase = ReadingPhase::Input;
        Ok(())
    }
    pub fn set_audio(&mut self, label: String, bytes: Vec<u8>) -> Result<(), SafeError> {
        self.clear_audio()?;
        match AudioInput::parse(bytes) {
            Ok(a) => {
                self.audio = Some(a);
                self.audio_label = label;
                Ok(())
            }
            Err(e) => {
                self.error = Some(e.clone());
                Err(e)
            }
        }
    }
    pub fn set_validated_audio(
        &mut self,
        label: String,
        audio: AudioInput,
    ) -> Result<(), SafeError> {
        self.clear_audio()?;
        self.audio = Some(audio);
        self.audio_label = label;
        Ok(())
    }
    pub fn begin_settings(&mut self) -> Result<SettingsView, SafeError> {
        self.editable()?;
        let host = self
            .connection
            .as_ref()
            .map(|c| c.host().as_str().to_owned())
            .unwrap_or_default();
        self.draft = Some(SettingsDraft {
            host: host.clone(),
            key: None,
        });
        Ok(SettingsView {
            host,
            credential_present: self.connection.is_some(),
        })
    }
    pub fn set_settings_draft(
        &mut self,
        host: String,
        key: Option<String>,
    ) -> Result<(), SafeError> {
        self.editable()?;
        if self.draft.is_none() {
            return Err(local(ErrorCode::InvalidState));
        }
        self.draft = Some(SettingsDraft {
            host,
            key: key.map(Zeroizing::new),
        });
        Ok(())
    }
    pub fn save_settings(&mut self) -> Result<(), SafeError> {
        self.editable()?;
        let draft = self
            .draft
            .as_ref()
            .ok_or_else(|| local(ErrorCode::InvalidState))?;
        let host = ApiHost::parse(&draft.host)?;
        let candidate = match draft.key.as_ref() {
            Some(key) => Connection::new(host, ApiKey::new(key.to_string())?),
            None => self
                .connection
                .as_ref()
                .ok_or_else(|| local(ErrorCode::InvalidKey))?
                .with_host(host)?,
        };
        // Persist first: a failed OS write must not change a pending confirmation or in-memory connection.
        let next_generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| local(ErrorCode::InvalidState))?;
        self.store.save(&candidate)?;
        self.generation = next_generation;
        self.retirement_evidence
            .generation
            .store(next_generation, Ordering::Release);
        self.connection = Some(candidate);
        self.draft = None;
        self.prepared = None;
        self.error = None;
        self.phase = ReadingPhase::Input;
        Ok(())
    }
    pub fn cancel_settings(&mut self) {
        self.draft = None;
    }
    pub fn prepare(&mut self) -> Result<PreparedPreview, SafeError> {
        self.editable()?;
        if self.transport.is_none() {
            return Err(local(ErrorCode::Network));
        }
        if self.draft.is_some() {
            return Err(local(ErrorCode::InvalidState));
        }
        let audio = self
            .audio
            .clone()
            .ok_or_else(|| local(ErrorCode::AudioEmpty))?;
        let connection = self
            .connection
            .clone()
            .ok_or_else(|| local(ErrorCode::InvalidKey))?;
        let audio_format = audio.wire_format();
        let snapshot = EvaluationSnapshot::new(audio, self.target.reference.clone(), connection)?;
        self.serial = match self.serial.checked_add(1) {
            Some(n) => n,
            None => {
                self.invalidate_target();
                return Err(local(ErrorCode::InvalidState));
            }
        };
        let preview = PreparedPreview {
            id: PreparedId {
                owner: self.owner,
                generation: self.generation,
                serial: self.serial,
            },
            audio_label: self.audio_label.clone(),
            audio_info: snapshot.audio_info().clone(),
            audio_format,
            reference: snapshot.reference().as_str().to_owned(),
            host: snapshot.host().as_str().to_owned(),
            requested_model: REQUESTED_MODEL,
            requested_effort: REQUESTED_EFFORT,
            purpose: "例文の発音・強弱・リズムの改善点を確認する",
            recipient: "この評価画面のみ（教材・成績・Codexへは反映しない）",
        };
        self.prepared = Some(Prepared {
            snapshot,
            preview: preview.clone(),
        });
        self.phase = ReadingPhase::Confirming;
        self.error = None;
        Ok(preview)
    }
    pub fn human_send(
        &mut self,
        id: PreparedId,
        runtime: &tokio::runtime::Handle,
    ) -> Result<(), SafeError> {
        if self.phase == ReadingPhase::Running {
            return Err(local(ErrorCode::Busy));
        }
        if self.phase != ReadingPhase::Confirming
            || self.draft.is_some()
            || self.prepared.as_ref().map(|p| p.preview.id) != Some(id)
        {
            return Err(local(ErrorCode::InvalidState));
        }
        let prepared = self
            .prepared
            .take()
            .ok_or_else(|| local(ErrorCode::InvalidState))?;
        let token = CancellationToken::new();
        let gate = Arc::new(Mutex::new(SendGate::default()));
        let transport: Arc<dyn Transport> = Arc::new(GatedTransport {
            inner: self
                .transport
                .clone()
                .ok_or_else(|| local(ErrorCode::Network))?,
            gate: gate.clone(),
        });
        let (sender, receiver) = mpsc::channel();
        let child_token = token.clone();
        self.phase = ReadingPhase::Running;
        self.result = None;
        self.error = None;
        let handle = runtime.spawn(async move {
            let result = evaluate(prepared.snapshot, transport, child_token).await;
            let _ = sender.send(result);
        });
        self.worker = Some(Worker {
            generation: self.generation,
            token,
            gate,
            receiver,
            handle,
        });
        Ok(())
    }
    pub fn poll(&mut self) {
        self.reapers.retain(|h| !h.is_finished());
        if self.phase != ReadingPhase::Running {
            return;
        }
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let received = match worker.receiver.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(SafeError::new(
                ErrorCode::Network,
                self.worker_disposition(),
            ))),
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(result) = received {
            if worker.generation != self.generation || worker.token.is_cancelled() {
                return;
            }
            self.disposition = self.worker_disposition();
            match result {
                Ok(r) => {
                    self.result = Some(r);
                    self.phase = ReadingPhase::Completed;
                }
                Err(e) => {
                    self.error = Some(SafeError::new(e.code(), self.disposition));
                    self.phase = ReadingPhase::Failed;
                }
            }
            if let Some(worker) = self.worker.take() {
                self.reapers.push(worker.handle);
            }
        }
    }
    fn worker_disposition(&self) -> SendDisposition {
        self.worker.as_ref().map_or(self.disposition, |w| {
            if w.gate.lock().unwrap_or_else(|e| e.into_inner()).started {
                SendDisposition::MayHaveBeenSent
            } else {
                SendDisposition::NotSent
            }
        })
    }
    fn stop_worker(&mut self) {
        self.generation = self.generation.checked_add(1).unwrap_or(u64::MAX);
        self.retirement_evidence
            .generation
            .store(self.generation, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let mut gate = worker.gate.lock().unwrap_or_else(|e| e.into_inner());
            gate.cancelled = true;
            self.disposition = if gate.started {
                SendDisposition::MayHaveBeenSent
            } else {
                SendDisposition::NotSent
            };
            drop(gate);
            worker.token.cancel();
            worker.handle.abort();
            self.reapers.push(worker.handle);
        }
        self.prepared = None;
        self.draft = None;
        self.result = None;
    }
    pub fn cancel(&mut self) {
        self.stop_worker();
        if !matches!(self.phase, ReadingPhase::Closed | ReadingPhase::Invalidated) {
            self.phase = ReadingPhase::Cancelled;
            self.error = Some(SafeError::new(ErrorCode::Cancelled, self.disposition));
        }
    }
    pub fn invalidate_target(&mut self) {
        self.stop_worker();
        if self.phase != ReadingPhase::Closed {
            self.phase = ReadingPhase::Invalidated;
            self.error = Some(local(ErrorCode::InvalidState));
        }
    }
    pub fn restart(&mut self) -> Result<(), SafeError> {
        if !matches!(
            self.phase,
            ReadingPhase::Completed | ReadingPhase::Failed | ReadingPhase::Cancelled
        ) {
            return Err(local(ErrorCode::InvalidState));
        }
        if !self.reapers.is_empty() {
            return Err(local(ErrorCode::Busy));
        }
        self.advance()?;
        self.phase = ReadingPhase::Input;
        self.result = None;
        self.error = None;
        self.prepared = None;
        self.disposition = SendDisposition::NotSent;
        Ok(())
    }
    pub fn close(&mut self) {
        self.stop_worker();
        self.phase = ReadingPhase::Closed;
        self.audio = None;
        self.audio_label.clear();
        self.connection = None;
        self.error = None;
    }
}
impl Drop for ReadingController {
    fn drop(&mut self) {
        self.close();
        for h in &self.reapers {
            h.abort();
        }
        // close has removed the receiver and revoked adoption. Preserve the actual
        // handles, without waiting for cancellation or changing the existing aborts.
        match self.retirement_evidence.state.try_lock() {
            Ok(mut custody) => {
                custody.reapers = std::mem::take(&mut self.reapers);
                custody.owner_alive = false;
            }
            Err(_) => self.retirement_evidence.lost.store(true, Ordering::Release),
        }
    }
}

// C0-O author-owned: independent C0-01/02 tests; no production behavior below.
#[cfg(test)]
#[path = "../tools/qwen-audio/tests/fixtures/reuse/mod.rs"]
mod c0_fixture;

#[cfg(test)]
mod c0_runtime_observation_tests {
    use super::*;
    use c0_fixture::{audio, expected, Reply, Store, Wire};

    fn controller() -> (ReadingController, Arc<Store>, Arc<Wire>) {
        let store = Store::configured();
        let wire = Wire::new(Reply::Pending);
        let controller = ReadingController::new(
            ReadingTarget::new("c0-synthetic".into(), vec![1], "The sun is bright.".into())
                .unwrap(),
            store.clone(),
            wire.clone(),
        )
        .unwrap();
        (controller, store, wire)
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    // The runtime advances only when the test explicitly drives it. No sleeps or
    // competing executor thread can complete an abort during an observation.
    fn drive_finished(runtime: &tokio::runtime::Runtime, task: tokio::task::AbortHandle) {
        runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !task.is_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("controlled local task must complete; timeout is a fixture failure");
        });
    }

    fn queued_result(
        c: &mut ReadingController,
        rt: &tokio::runtime::Runtime,
    ) -> tokio::task::AbortHandle {
        let (sender, receiver) = mpsc::channel();
        let handle = rt.spawn(async move {
            sender.send(Ok(expected(false))).unwrap();
        });
        let observer = handle.abort_handle();
        c.phase = ReadingPhase::Running;
        c.worker = Some(Worker {
            generation: c.generation,
            token: CancellationToken::new(),
            gate: Arc::new(Mutex::new(SendGate {
                cancelled: false,
                started: true,
            })),
            receiver,
            handle,
        });
        observer
    }

    #[test]
    fn c001_initial_snapshot_is_owner_scoped_and_read_only() {
        let (c, store, wire) = controller();
        let owner = c.owner;
        for _ in 0..3 {
            let s = c.runtime_snapshot();
            assert_eq!((s.owner(), s.generation(), s.serial()), (owner, 1, 0));
            assert_eq!(s.phase(), ReadingPhase::Input);
            assert!(!s.worker_present());
            assert_eq!(s.worker_finished(), None);
            assert_eq!((s.reaper_count(), s.unfinished_reapers()), (0, 0));
            assert!(
                !s.has_audio() && !s.has_prepared() && !s.has_result() && !s.has_settings_draft()
            );
            assert!(matches!(
                c.runtime_witness().snapshot().state(),
                ReadingRetirementState::OwnerAlive
            ));
        }
        assert_eq!(store.loads.load(Ordering::SeqCst), 1);
        assert_eq!(store.saves.load(Ordering::SeqCst), 0);
        assert_eq!(wire.count(), 0);
    }

    #[test]
    fn c002_snapshot_preserves_audio_prepared_draft_and_result_bytes() {
        let (mut c, store, wire) = controller();
        c.set_audio("synthetic.wav".into(), audio()).unwrap();
        let prepared = c.prepare().unwrap();
        c.begin_settings().unwrap();
        c.set_settings_draft(
            c0_fixture::HOST.into(),
            Some("synthetic-unsaved-key".into()),
        )
        .unwrap();
        // A retained result is independent from prepared/audio flags.
        c.result = Some(expected(false));
        let generation = c.generation;
        for _ in 0..3 {
            let s = c.runtime_snapshot();
            assert!(s.has_audio() && s.has_prepared() && s.has_result() && s.has_settings_draft());
            assert_eq!(s.generation(), generation);
            assert_eq!(s.serial(), 1);
            assert_eq!(s.phase(), ReadingPhase::Confirming);
            assert_eq!(c.audio.as_ref().unwrap().bytes(), audio());
            assert_eq!(c.prepared.as_ref().unwrap().preview.id, prepared.id);
            assert_eq!(
                c.draft.as_ref().unwrap().key.as_ref().unwrap().as_str(),
                "synthetic-unsaved-key"
            );
            assert_eq!(
                c.result.as_ref().unwrap().feedback.summary,
                "語尾まで聞き取れる。"
            );
        }
        assert_eq!(store.saves.load(Ordering::SeqCst), 0);
        assert_eq!(wire.count(), 0);
    }

    #[test]
    fn c001_finished_worker_is_not_polled_or_adopted_by_observer() {
        let (mut c, _, wire) = controller();
        let rt = runtime();
        let task = queued_result(&mut c, &rt);
        drive_finished(&rt, task);
        for _ in 0..3 {
            let s = c.runtime_snapshot();
            assert!(s.worker_present());
            assert_eq!(s.worker_finished(), Some(true));
            assert_eq!(s.phase(), ReadingPhase::Running);
            assert!(!s.has_result());
            assert_eq!(s.reaper_count(), 0);
        }
        c.poll();
        assert_eq!(c.phase, ReadingPhase::Completed);
        assert_eq!(
            c.result.as_ref().unwrap().feedback.summary,
            "語尾まで聞き取れる。"
        );
        let after = c.runtime_snapshot();
        assert_eq!((after.reaper_count(), after.unfinished_reapers()), (1, 0));
        c.runtime_snapshot();
        assert_eq!(
            c.reapers.len(),
            1,
            "observer must not retain/filter finished handles"
        );
        c.poll();
        assert!(c.reapers.is_empty());
        assert_eq!(wire.count(), 0, "synthetic channel did not send externally");
    }

    #[test]
    fn c001_cancel_and_close_are_not_finished_task_evidence() {
        for close in [false, true] {
            let (mut c, _, wire) = controller();
            let rt = runtime();
            c.set_audio("synthetic.wav".into(), audio()).unwrap();
            let id = c.prepare().unwrap().id;
            c.human_send(id, rt.handle()).unwrap();
            let task = c.worker.as_ref().unwrap().handle.abort_handle();
            let token = c.worker.as_ref().unwrap().token.clone();
            if close {
                c.close();
            } else {
                c.cancel();
            }
            assert!(token.is_cancelled());
            let s = c.runtime_snapshot();
            assert_eq!(
                s.phase(),
                if close {
                    ReadingPhase::Closed
                } else {
                    ReadingPhase::Cancelled
                }
            );
            assert!(!s.worker_present());
            assert_eq!((s.reaper_count(), s.unfinished_reapers()), (1, 1));
            assert!(matches!(
                c.runtime_witness().snapshot().state(),
                ReadingRetirementState::OwnerAlive
            ));
            drive_finished(&rt, task);
            assert_eq!(c.runtime_snapshot().unfinished_reapers(), 0);
            assert_eq!(c.runtime_snapshot().reaper_count(), 1);
            assert_eq!(wire.count(), 0);
        }
    }

    #[test]
    fn c001_drop_transfers_the_actual_unfinished_handle_to_witness() {
        let (mut c, _, _) = controller();
        let rt = runtime();
        c.set_audio("synthetic.wav".into(), audio()).unwrap();
        let id = c.prepare().unwrap().id;
        c.human_send(id, rt.handle()).unwrap();
        let task = c.worker.as_ref().unwrap().handle.abort_handle();
        let witness = c.runtime_witness();
        let owner = c.owner;
        let generation = c.generation;
        drop(c);
        for _ in 0..3 {
            let s = witness.snapshot();
            assert_eq!(s.owner(), owner);
            assert!(s.generation() > generation);
            assert!(matches!(s.state(), ReadingRetirementState::TasksPending));
            assert!(!task.is_finished());
        }
        drive_finished(&rt, task);
        assert!(matches!(
            witness.snapshot().state(),
            ReadingRetirementState::TasksFinished
        ));
    }

    #[test]
    fn c001_late_queued_result_cannot_reenter_after_cancel_and_retry() {
        let (mut c, _, _) = controller();
        let rt = runtime();
        c.set_audio("synthetic.wav".into(), audio()).unwrap();
        let task = queued_result(&mut c, &rt);
        drive_finished(&rt, task);
        c.cancel();
        c.runtime_snapshot();
        assert_eq!(c.restart().unwrap_err().code(), ErrorCode::Busy);
        c.poll();
        c.restart().unwrap();
        assert_eq!(c.runtime_snapshot().phase(), ReadingPhase::Input);
        assert!(!c.runtime_snapshot().has_result());
        assert_eq!(c.audio.as_ref().unwrap().bytes(), audio());
        assert_eq!(c.disposition, SendDisposition::NotSent);
    }

    #[test]
    fn c001_empty_drop_is_finished_but_saturated_generation_is_unknown() {
        let (c, _, _) = controller();
        let witness = c.runtime_witness();
        drop(c);
        assert!(matches!(
            witness.snapshot().state(),
            ReadingRetirementState::TasksFinished
        ));
        let (mut c, _, _) = controller();
        c.generation = u64::MAX;
        let witness = c.runtime_witness();
        drop(c);
        assert!(matches!(
            witness.snapshot().state(),
            ReadingRetirementState::Unknown
        ));
    }

    #[test]
    fn c001_witness_read_contention_is_temporary_but_failed_drop_transfer_is_sticky() {
        let (c, _, _) = controller();
        let witness = c.runtime_witness();
        let evidence = c.retirement_evidence.clone();
        let guard = evidence.state.lock().unwrap();
        assert!(matches!(
            witness.snapshot().state(),
            ReadingRetirementState::Unknown
        ));
        drop(guard);
        assert!(matches!(
            witness.snapshot().state(),
            ReadingRetirementState::OwnerAlive
        ));

        let rt = runtime();
        let (mut c, _, _) = controller();
        c.set_audio("synthetic.wav".into(), audio()).unwrap();
        let id = c.prepare().unwrap().id;
        c.human_send(id, rt.handle()).unwrap();
        let task = c.worker.as_ref().unwrap().handle.abort_handle();
        let witness = c.runtime_witness();
        let evidence = c.retirement_evidence.clone();
        let guard = evidence.state.lock().unwrap();
        drop(c);
        drop(guard);
        assert!(matches!(
            witness.snapshot().state(),
            ReadingRetirementState::Unknown
        ));
        drive_finished(&rt, task);
        assert!(
            matches!(witness.snapshot().state(), ReadingRetirementState::Unknown),
            "finishing a detached task cannot repair lost custody"
        );
    }
}
#[cfg(all(test, not(feature = "early-trial")))]
#[path = "qwen_reading/saved_tests.rs"]
mod saved_tests;
