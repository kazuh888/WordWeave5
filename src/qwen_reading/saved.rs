//! One confirmation for one immutable saved trial. History owns the commit
//! and the worker thread, including its join and terminal result adoption.
use super::*;
use crate::audio_history::{
    jobs::SavedTrial, AdviceRun, AdviceRunState, AdviceVersions, AudioFormat, Origin, RecordedAt,
    RunId, SendCertainty, Sha256,
};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdviceContext {
    pub input_generation: u64,
    pub connection_generation: u64,
    pub editing: bool,
}

struct Pending {
    prepared: Prepared,
    audio: AudioInput,
    connection: Connection,
    store: Arc<dyn CredentialStore>,
    transport: Arc<dyn Transport>,
}

pub struct PreparedAdvice {
    saved: SavedTrial,
    context: AdviceContext,
    pending: Option<Pending>,
}

pub struct AdviceClaim {
    saved: SavedTrial,
    context: AdviceContext,
    pending: Pending,
    control: AdviceControl,
    #[cfg(test)]
    hook: Option<AdviceHook>,
    #[cfg(test)]
    pause_time: bool,
}

fn invalid() -> SafeError {
    local(ErrorCode::InvalidState)
}

fn hash(bytes: &[u8]) -> Result<Sha256, SafeError> {
    Sha256::parse(&crate::assets::sha256(bytes).map_err(|_| invalid())?).map_err(|_| invalid())
}

impl PreparedAdvice {
    pub(crate) fn prepare(
        saved: SavedTrial,
        audio: AudioInput,
        context: AdviceContext,
        store: Arc<dyn CredentialStore>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, SafeError> {
        let trial = saved.trial();
        let source = &trial.input.audio;
        let reference = &trial.input.reference.text;
        let info = audio.info();
        if context.editing
            || !(1..u64::MAX).contains(&context.input_generation)
            || !(1..u64::MAX).contains(&context.connection_generation)
            || trial.trashed_at.is_some()
            || &trial.id != saved.trial_id()
            || audio.bytes().len() as u64 != source.original.bytes
            || info.sample_rate != source.rate
            || info.channels != source.channels
            || info.frames != source.frames
            || !matches!(
                (source.format, audio.wire_format()),
                (AudioFormat::Wav, "wav")
                    | (AudioFormat::Mp3, "mp3")
                    | (AudioFormat::Aac, "aac")
                    | (AudioFormat::Amr, "amr")
                    | (AudioFormat::ThreeGp | AudioFormat::ThreeGpp, "3gp")
            )
            || &hash(audio.bytes())? != saved.audio_hash()
            || &hash(reference.as_bytes())? != saved.reference_hash()
        {
            return Err(invalid());
        }
        let target = ReadingTarget::new(
            trial.id.as_str().to_owned(),
            saved.target().expected.sha256.as_str().as_bytes().to_vec(),
            reference.clone(),
        )?;
        let label = match source.origin {
            Origin::CapturedWav => "マイク録音",
            Origin::Imported => "ファイル取込",
        };
        let mut controller = ReadingController::new(target, store.clone(), transport.clone())?;
        if let Some(error) = controller.error.take() {
            return Err(error);
        }
        controller.set_validated_audio(label.to_owned(), audio.clone())?;
        controller.prepare()?;
        let mut prepared = controller.prepared.take().ok_or_else(invalid)?;
        prepared.preview.recipient =
            "Alibaba Cloudで評価し、この試行に結果を保存する（教材・成績・Codexへは反映しない）";
        Ok(Self {
            saved,
            context,
            pending: Some(Pending {
                prepared,
                audio,
                connection: controller.connection.take().ok_or_else(invalid)?,
                store,
                transport,
            }),
        })
    }

    pub fn saved(&self) -> &SavedTrial {
        &self.saved
    }

    pub fn context(&self) -> AdviceContext {
        self.context
    }

    pub fn preview(&self) -> Option<&PreparedPreview> {
        self.pending.as_ref().map(|p| &p.prepared.preview)
    }

    pub fn audio(&self) -> Option<&AudioInput> {
        self.pending.as_ref().map(|p| &p.audio)
    }

    pub fn invalidate(&mut self) {
        self.pending = None;
    }

    pub fn claim_advice(
        &mut self,
        id: PreparedId,
        shown: &SavedTrial,
        current: AdviceContext,
    ) -> Result<AdviceClaim, SafeError> {
        if current.input_generation != self.context.input_generation
            || current.connection_generation != self.context.connection_generation
            || shown.target() != self.saved.target()
            || shown.trial().input != self.saved.trial().input
            || shown.trial().trashed_at.is_some()
        {
            self.invalidate();
            return Err(invalid());
        }
        if current.editing || self.preview().map(|p| p.id) != Some(id) {
            return Err(invalid());
        }
        Ok(AdviceClaim {
            saved: self.saved.clone(),
            context: self.context,
            pending: self.pending.take().ok_or_else(invalid)?,
            control: AdviceControl {
                gate: Arc::new(Mutex::new(SendGate::default())),
                token: CancellationToken::new(),
            },
            #[cfg(test)]
            hook: None,
            #[cfg(test)]
            pause_time: false,
        })
    }
}

#[derive(Clone)]
pub struct AdviceControl {
    gate: Arc<Mutex<SendGate>>,
    token: CancellationToken,
}

impl AdviceControl {
    pub fn cancel(&self) {
        self.gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled = true;
        self.token.cancel();
    }

    pub fn started(&self) -> bool {
        self.gate.lock().unwrap_or_else(|e| e.into_inner()).started
    }

    pub fn cancelled(&self) -> bool {
        self.gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled
    }
}

pub(crate) struct AdviceReply {
    pub(crate) result: Result<EvaluationResult, SafeError>,
    pub(crate) started: bool,
}

impl AdviceClaim {
    pub fn saved(&self) -> &SavedTrial {
        &self.saved
    }

    pub fn control(&self) -> AdviceControl {
        self.control.clone()
    }

    pub(crate) fn sending(&self, id: RunId, at: RecordedAt) -> Result<AdviceRun, SafeError> {
        let saved = &self.saved;
        let p = &self.pending.prepared.preview;
        let info = &p.audio_info;
        let destination = crate::assets::sha256(p.host.as_bytes()).map_err(|_| invalid())?;
        // Ordered, versioned fields. Never include a key or key fingerprint.
        let record = serde_json::json!([
            "wordweave5/advice-confirmation/v1",
            saved.trial_id(),
            saved.trial().revision,
            saved.target().expected.sha256,
            saved.audio_hash(),
            saved.reference_hash(),
            p.audio_label,
            p.audio_format,
            info.byte_len,
            info.sample_rate,
            info.channels,
            info.frames,
            "Alibaba Cloud",
            p.purpose,
            p.recipient,
            destination,
            p.requested_model,
            p.requested_effort,
            [p.id.owner, p.id.generation, p.id.serial],
            self.context.input_generation,
            self.context.connection_generation,
            id,
            [at.utc_millis, at.offset_minutes]
        ]);
        let run = AdviceRun {
            schema_version: 1,
            id,
            trial: saved.trial_id().clone(),
            audio: saved.audio_hash().clone(),
            reference: saved.reference_hash().clone(),
            confirmed_at: at,
            confirmation: hash(&serde_json::to_vec(&record).map_err(|_| invalid())?)?,
            destination,
            versions: AdviceVersions {
                provider: format!(
                    "qwen-audio/v1;model={REQUESTED_MODEL};effort={REQUESTED_EFFORT}"
                ),
                prompt: "reading/v1".into(),
                parser: "reading-sse/v1".into(),
            },
            state: AdviceRunState::Sending,
            send: SendCertainty::NotSent,
            started_at: at,
            ended_at: None,
            result: None,
            failure: None,
        };
        run.validate().map_err(|_| invalid())?;
        Ok(run)
    }

    // The caller owns a dedicated OS thread. Do not return a live runtime or
    // allow a controller/dialog to detach it during shutdown.
    fn perform(self) -> AdviceReply {
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.enable_all();
        #[cfg(test)]
        if self.pause_time {
            builder.start_paused(true);
        }
        let Ok(runtime) = builder.build() else {
            return AdviceReply {
                result: Err(invalid()),
                started: false,
            };
        };
        let Pending {
            prepared,
            connection,
            store,
            transport,
            ..
        } = self.pending;
        #[cfg(test)]
        let transport = observe_inner(transport, self.hook.clone());
        let checked = Arc::new(CredentialTransport {
            store,
            connection: Mutex::new(Some(connection)),
            rejection: OnceLock::new(),
            gated: GatedTransport {
                inner: transport,
                gate: self.control.gate.clone(),
            },
            #[cfg(test)]
            hook: self.hook.clone(),
        });
        let result = runtime.block_on(evaluate(
            prepared.snapshot,
            checked.clone(),
            self.control.token.clone(),
        ));
        let rejection = checked.rejection.get().copied();
        drop(checked);
        drop(runtime);
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            hook(AdvicePoint::AfterRuntimeShutdownBeforeJoin);
        }
        let started = self.control.started();
        let disposition = if started {
            SendDisposition::MayHaveBeenSent
        } else {
            SendDisposition::NotSent
        };
        let result = if self.control.cancelled() {
            Err(SafeError::new(ErrorCode::Cancelled, disposition))
        } else if !started {
            let code = rejection
                .or_else(|| result.err().map(|e| e.code()))
                .unwrap_or(ErrorCode::InvalidState);
            Err(local(code))
        } else {
            result.map_err(|e| SafeError::new(e.code(), disposition))
        };
        AdviceReply { result, started }
    }
}

pub(crate) fn dispatch_once(proof: crate::audio_history::jobs::FreshSending) -> AdviceReply {
    proof.into_claim().perform()
}

// evaluate maps any transport rejection to Network. Retain only the local
// refusal code for this claim so the host can report pre-send failures.
struct CredentialTransport {
    store: Arc<dyn CredentialStore>,
    connection: Mutex<Option<Connection>>,
    rejection: OnceLock<ErrorCode>,
    gated: GatedTransport,
    #[cfg(test)]
    hook: Option<AdviceHook>,
}

impl Transport for CredentialTransport {
    fn send<'a>(&'a self, request: ProviderRequest) -> TransportFuture<'a> {
        let expected = self
            .connection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some(expected) = expected else {
            return Box::pin(async { Err(TransportFailure::Network) });
        };
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            hook(AdvicePoint::BeforeCredentialReload);
        }
        let rejection = match self.store.load() {
            Ok(Some(current)) if current.same_credentials(&expected) => None,
            Ok(_) => Some(ErrorCode::InvalidKey),
            Err(_) => Some(ErrorCode::CredentialRead),
        };
        drop(expected);
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            let vacant = self
                .connection
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none();
            hook(AdvicePoint::CredentialComparisonReleased { vacant });
            hook(AdvicePoint::AfterCredentialReloadBeforeGate);
        }
        if let Some(code) = rejection {
            let _ = self.rejection.set(code);
            return Box::pin(async { Err(TransportFailure::Network) });
        }
        self.gated.send(request)
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdvicePoint {
    BeforeCredentialReload,
    CredentialComparisonReleased { vacant: bool },
    AfterCredentialReloadBeforeGate,
    AfterGateStartedBeforeInnerSend,
    AfterRuntimeShutdownBeforeJoin,
}

#[cfg(test)]
type AdviceHook = Arc<dyn Fn(AdvicePoint) + Send + Sync>;

#[cfg(test)]
impl AdviceClaim {
    pub(super) fn dispatch_worker(self) -> AdviceReply {
        self.perform()
    }

    pub(crate) fn observe(&mut self, hook: AdviceHook) {
        self.hook = Some(hook);
    }

    pub(crate) fn pause_time(&mut self) {
        self.pause_time = true;
    }
}

#[cfg(test)]
fn observe_inner(inner: Arc<dyn Transport>, hook: Option<AdviceHook>) -> Arc<dyn Transport> {
    struct ObservedInner(Arc<dyn Transport>, AdviceHook);
    impl Transport for ObservedInner {
        fn send<'a>(&'a self, request: ProviderRequest) -> TransportFuture<'a> {
            (self.1)(AdvicePoint::AfterGateStartedBeforeInnerSend);
            self.0.send(request)
        }
    }
    match hook {
        Some(hook) => Arc::new(ObservedInner(inner, hook)),
        None => inner,
    }
}
