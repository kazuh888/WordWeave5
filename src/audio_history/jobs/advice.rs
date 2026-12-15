//! A claim can cross into the transport only through a new, fully verified
//! Sending commit. Neither a receipt nor a retained result carries a claim.
use super::*;
use crate::qwen_reading::saved::{
    dispatch_once, AdviceClaim, AdviceContext, AdviceControl, PreparedAdvice,
};
use qwen_audio::{Assessment, CredentialStore, ErrorCode, EvaluationResult, Transport};
use std::{sync::OnceLock, time::Instant};

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AdviceJobPoint {
    DecodeStart { budget: usize },
    BeforeCopy { bytes: u64 },
    AfterDecode,
    BeforeSendingCommit,
    AfterPointerWrite,
    SendingVerified,
    BeforeAssembly,
}

pub struct AdvicePreparation {
    pub prepared: PreparedAdvice,
    pub cleanup_warning: bool,
}

#[derive(Clone, Debug)]
pub enum AdviceFailure {
    History(HistoryError),
    Unconfirmed(HistoryError),
    Qwen(ErrorCode),
    StopUnknown,
}

impl From<HistoryError> for AdviceFailure {
    fn from(value: HistoryError) -> Self {
        Self::History(value)
    }
}

impl From<qwen_audio::SafeError> for AdviceFailure {
    fn from(value: qwen_audio::SafeError) -> Self {
        Self::Qwen(value.code())
    }
}

pub struct AdviceStop {
    pub cause: AdviceFailure,
    warning: bool,
    saved: Option<Box<SavedTrial>>,
    retry: Option<Box<SaveAttempt>>,
}

impl AdviceStop {
    pub fn stopped(&self) -> bool {
        !matches!(self.cause, AdviceFailure::StopUnknown)
    }

    pub fn cleanup_warning(&self) -> bool {
        self.warning
    }

    pub fn saved(&self) -> Option<&SavedTrial> {
        self.saved.as_deref()
    }

    pub fn into_retry(self) -> Option<SaveAttempt> {
        self.retry.map(|attempt| *attempt)
    }
}

pub(crate) struct FreshSending(AdviceClaim);

impl FreshSending {
    pub(crate) fn into_claim(self) -> AdviceClaim {
        self.0
    }
}

pub struct StartedAdvice {
    proof: FreshSending,
    worker: HistoryWorker,
    saved: SavedTrial,
    run: AdviceRun,
    control: JobControl,
    terminal: OperationId,
    warning: bool,
}

impl StartedAdvice {
    pub fn saved(&self) -> &SavedTrial {
        &self.saved
    }

    pub fn run(&self) -> &AdviceRun {
        &self.run
    }

    pub fn control(&self) -> AdviceControl {
        self.proof.0.control()
    }

    /// The host still owns the one-use permission because no dispatch worker
    /// took it. No runtime, credential lookup or storage access is needed.
    pub fn into_not_started(self) -> Result<(AdviceCompletion, JobControl), HistoryError> {
        let gate = self.control();
        let cancelled = gate.cancelled() || self.control.is_cancelled();
        gate.cancel();
        conflict(!gate.started())?;
        drop(self.proof);
        let code = if cancelled {
            ErrorCode::Cancelled
        } else {
            ErrorCode::InvalidState
        };
        let mut terminal = self.run.clone();
        terminal.ended_at = Some(recorded_now());
        fail_run(&mut terminal, code, false);
        let completion = AdviceCompletion {
            saved: self.saved,
            sending: self.run,
            control: self.control.clone(),
            gate,
            started: false,
            operation: self.terminal,
            terminal,
            result: None,
            encoded: OnceLock::new(),
            storage_error: None,
            failure: Some(code),
        };
        Ok((completion, self.control))
    }

    pub fn cleanup_warning(&self) -> bool {
        self.warning
    }
}

fn advice_ids() -> Result<(RunId, OperationId, OperationId), HistoryError> {
    #[cfg(test)]
    if let Some(ids) = advice_tests::test_ids() {
        return Ok(ids);
    }
    let uuid = || uuid::Uuid::new_v4().to_string();
    Ok((
        RunId::parse(&uuid()).map_err(contract_error)?,
        OperationId::parse(&uuid()).map_err(contract_error)?,
        OperationId::parse(&uuid()).map_err(contract_error)?,
    ))
}

fn check_control(control: &JobControl, deadline: Instant) -> Result<(), AdviceFailure> {
    if control.is_cancelled() {
        Err(AdviceFailure::Qwen(ErrorCode::Cancelled))
    } else if Instant::now() >= deadline {
        Err(AdviceFailure::Qwen(ErrorCode::AudioDecodeTimeout))
    } else {
        Ok(())
    }
}

impl HistoryWorker {
    // A trial can have a pending terminal write even if its intent is not on
    // the first recovery page. Exclude only verified ancestors and receipts.
    fn check_advice_idle(
        &mut self,
        saved: &SavedTrial,
        control: &JobControl,
    ) -> Result<(), AdviceFailure> {
        conflict(saved.directory == self.storage.dir)?;
        let reader = HistoryReader::new(&self.storage);
        for id in saved.trial.analysis.keys() {
            if reader.read_analysis(saved.trial(), id)?.run.state == AnalysisRunState::Running {
                return Err(error(HistoryErrorKind::Busy).into());
            }
        }
        for id in saved.trial.advice.keys() {
            if reader.read_advice(saved.trial(), id)?.run.state == AdviceRunState::Sending {
                return Err(error(HistoryErrorKind::Busy).into());
            }
        }
        let root = self.current()?;
        let mut after = None;
        let mut superseded = SupersededIntents::new();
        loop {
            if control.is_cancelled() {
                return Err(AdviceFailure::Qwen(ErrorCode::Cancelled));
            }
            let page = self
                .writer()?
                .recover_page(after.as_ref(), Some(&mut superseded));
            if let Some(err) = page.diagnostics.into_iter().next() {
                return Err(err.into());
            }
            for candidate in page.candidates {
                if candidate.state == RecoveryState::AlreadyCommitted {
                    continue;
                }
                let (intent, _) = recovery::read_intent(&self.storage, &candidate.operation)?
                    .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
                conflict(
                    intent.operation == candidate.operation && intent.request == candidate.request,
                )?;
                let mutation: HistoryMutation = serde_json::from_str(&intent.mutation_json)
                    .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
                if mutation.affected() == saved.trial_id() {
                    return Err(error(HistoryErrorKind::Busy).into());
                }
            }
            conflict(self.current()? == root)?;
            after = page.next_after;
            if after.is_none() {
                return Ok(());
            }
        }
    }

    pub fn prepare_advice(
        &mut self,
        saved: &SavedTrial,
        control: &JobControl,
        context: AdviceContext,
        store: Arc<dyn CredentialStore>,
        transport: Arc<dyn Transport>,
    ) -> Result<AdvicePreparation, AdviceStop> {
        let mut warning = false;
        let prepare = || -> Result<PreparedAdvice, AdviceFailure> {
            let deadline = Instant::now() + acoustic_analysis::AnalysisLimits::v1().wall_time;
            let limit = |_| error(HistoryErrorKind::LimitExceeded);
            check_control(control, deadline)?;
            let audio = &saved.trial.input.audio;
            let length = audio.original.bytes;
            control
                .available(&[
                    local::HISTORY_IO,
                    usize::try_from(length).map_err(|_| error(HistoryErrorKind::LimitExceeded))?,
                ])
                .map_err(limit)?;
            self.check_advice_idle(saved, control)?;
            let original = self.read_saved_original(saved)?;
            let mut stopped = true;
            let decoded = self.decode_saved_audio_bytes(
                saved,
                original,
                control,
                deadline,
                &mut stopped,
                &mut warning,
            )?;
            let prepared =
                PreparedAdvice::prepare(saved.clone(), decoded, context, store, transport)?;
            check_control(control, deadline)?;
            Ok(prepared)
        };
        match prepare() {
            Ok(prepared) => Ok(AdvicePreparation {
                prepared,
                cleanup_warning: warning,
            }),
            Err(cause) => Err(AdviceStop {
                cause,
                warning,
                saved: None,
                retry: None,
            }),
        }
    }

    pub(super) fn decode_saved_audio_bytes(
        &self,
        saved: &SavedTrial,
        original: Vec<u8>,
        control: &JobControl,
        deadline: Instant,
        stopped_evidence: &mut bool,
        warning: &mut bool,
    ) -> Result<AudioInput, AdviceFailure> {
        let length = saved.trial.input.audio.original.bytes;
        let limit = |_| error(HistoryErrorKind::LimitExceeded);
        let copy = matches!(
            saved.trial.input.audio.format,
            AudioFormat::ThreeGp | AudioFormat::ThreeGpp
        );
        control
            .available(&[local::HISTORY_IO, original.capacity()])
            .map_err(limit)?;
        related(original.len() as u64 == length)?;
        let work = if copy {
            self.work_root(length, 2)?
        } else {
            self.check_work_budget(0, 0)?;
            std::path::absolute(self.storage.dir.join("audio-history/work")).map_err(io_error)?
        };
        let mut copied = false;
        let mut copy_error = None;
        let mut allow_copy = |bytes| {
            let permission = (|| {
                #[cfg(test)]
                advice_tests::event(AdviceJobPoint::BeforeCopy { bytes })?;
                related(copy && !copied && bytes == length)?;
                self.check_work_budget(bytes, 0)
            })();
            match permission {
                Ok(()) => {
                    copied = true;
                    true
                }
                Err(e) => {
                    copy_error = Some(e);
                    false
                }
            }
        };
        check_control(control, deadline)?;
        let budget = control.available(&[]).map_err(limit)?;
        #[cfg(test)]
        advice_tests::event(AdviceJobPoint::DecodeStart { budget })?;
        #[cfg(debug_assertions)]
        debug_worker::event(debug_worker::Event::Decode);
        let (decoded, stopped, cleanup) = AudioInput::decode_for_saved_evaluation(
            original,
            &control.token,
            deadline,
            &work,
            budget,
            &mut allow_copy,
        );
        #[cfg(test)]
        let (stopped, cleanup) = advice_tests::test_stop_evidence()
            .map_or((stopped, cleanup), |(stop, warn)| {
                (stopped && stop, cleanup || warn)
            });
        *stopped_evidence = stopped;
        *warning = cleanup;
        let residual = self.check_work_budget(0, 0);
        #[cfg(test)]
        let observed = advice_tests::event(AdviceJobPoint::AfterDecode);
        if !stopped {
            return Err(AdviceFailure::StopUnknown);
        }
        #[cfg(test)]
        observed?;
        if let Some(e) = copy_error {
            return Err(e.into());
        }
        residual?;
        check_control(control, deadline)?;
        let decoded = decoded?;
        related(copied == copy)?;
        Ok(decoded)
    }

    pub fn begin_advice(
        &mut self,
        claim: AdviceClaim,
        control: &JobControl,
    ) -> Result<StartedAdvice, AdviceStop> {
        let mut retry = None;
        let mut committed_saved = None;
        let mut warning = false;
        let begin = || -> Result<StartedAdvice, AdviceFailure> {
            let saved = claim.saved();
            let gate = claim.control();
            if gate.cancelled() || gate.started() || control.is_cancelled() {
                return Err(AdviceFailure::Qwen(ErrorCode::Cancelled));
            }
            let (id, operation, terminal) = advice_ids()?;
            conflict(operation != terminal)?;
            let run = claim.sending(id, recorded_now())?;
            let worker = HistoryWorker::for_store(&self.storage)?;
            self.check_advice_idle(saved, control)?;
            let latest = self.load_saved(saved.trial_id())?;
            conflict(latest.target == saved.target && latest.trial.input == saved.trial.input)?;
            let request = FrozenHistoryRequest::new(
                HistoryMutation::AddAdviceRun {
                    target: saved.target.clone(),
                    run: run.clone(),
                },
                vec![],
            )?;
            let attempt = self.at_current(operation, request)?;
            conflict(attempt.base() == Some(latest.root()))?;
            if let Some(observation) = self.next_write.take() {
                let _ = observation.0.set(attempt.identity());
            }
            let (verified, clean, cleanup) = match self.write_sending(&attempt, control) {
                Ok(value) => value,
                Err(cause) => {
                    if matches!(
                        cause,
                        AdviceFailure::History(_) | AdviceFailure::Unconfirmed(_)
                    ) {
                        retry = Some(Box::new(attempt));
                    }
                    return Err(cause);
                }
            };
            warning = cleanup;
            committed_saved = Some(Box::new(verified));
            if !clean {
                return Err(error(HistoryErrorKind::Io).into());
            }
            #[cfg(test)]
            advice_tests::event(AdviceJobPoint::SendingVerified)?;
            let verified = committed_saved
                .take()
                .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
            related(verified.trial.input == saved.trial.input)?;
            // Once confirmed, cancellation still needs a Failed/NotSent terminal.
            if control.is_cancelled() {
                gate.cancel();
            }
            Ok(StartedAdvice {
                worker,
                saved: *verified,
                proof: FreshSending(claim),
                run,
                control: control.clone(),
                terminal,
                warning,
            })
        };
        begin().map_err(|cause| AdviceStop {
            cause,
            warning,
            saved: committed_saved,
            retry,
        })
    }

    fn write_sending(
        &mut self,
        attempt: &SaveAttempt,
        control: &JobControl,
    ) -> Result<(SavedTrial, bool, bool), AdviceFailure> {
        // Never resume a start intent or treat an idempotent publication as
        // send permission. A retry goes through ordinary persist instead.
        let cancelled = AdviceFailure::Qwen(ErrorCode::Cancelled);
        if control.is_cancelled() {
            return Err(cancelled);
        }
        let published = {
            let mut writer = self.writer()?;
            let PrepareOutcome::Ready(prepared) =
                writer.prepare(attempt.operation.clone(), attempt.base(), &attempt.request)?
            else {
                return Err(error(HistoryErrorKind::Conflict).into());
            };
            if control.is_cancelled() {
                return Err(cancelled);
            }
            let PublishOutcome::Published(published) = writer.publish(&prepared)? else {
                return Err(error(HistoryErrorKind::Conflict).into());
            };
            published
        };
        #[cfg(test)]
        advice_tests::event(AdviceJobPoint::BeforeSendingCommit)?;
        #[cfg(test)]
        let commit =
            self.storage
                .commit_sending(&published, control.save_flag(), &TestFaults, || {
                    advice_tests::event(AdviceJobPoint::AfterPointerWrite)
                });
        #[cfg(not(test))]
        let commit = self.storage.commit_sending(
            &published,
            control.save_flag(),
            &crate::store::NoProgressFaults,
        );
        if matches!(commit, Ok((HistoryCommitOutcome::CancelledBeforeCommit, _))) {
            return Err(cancelled);
        }
        let committed = match self.writer().and_then(|w| w.confirm_committed(&published)) {
            Ok(value) => value,
            Err(err) if err.kind == HistoryErrorKind::Busy && commit.is_err() => {
                return Err(commit.unwrap_err().into());
            }
            Err(err) => {
                attempt.confirm_only.store(true, Ordering::Release);
                return Err(AdviceFailure::Unconfirmed(err));
            }
        };
        attempt.confirm_only.store(true, Ordering::Release);
        let clean = matches!(commit, Ok((HistoryCommitOutcome::Committed(ref value), true)) if value == &committed);
        let PersistOutcome::Committed(saved) = self
            .readback(attempt, &committed)
            .map_err(AdviceFailure::Unconfirmed)?
        else {
            return Err(error(HistoryErrorKind::Conflict).into());
        };
        let warning = self
            .writer()
            .and_then(|mut w| w.finish(&committed))
            .is_err();
        Ok((saved, clean, warning))
    }
}

struct Encoded {
    run: AdviceRun,
    payload: Arc<[u8]>,
}

pub struct AdviceCompletion {
    saved: SavedTrial,
    sending: AdviceRun,
    control: JobControl,
    gate: AdviceControl,
    started: bool,
    operation: OperationId,
    terminal: AdviceRun,
    result: Option<AdviceResult>,
    encoded: OnceLock<Encoded>,
    storage_error: Option<HistoryError>,
    failure: Option<ErrorCode>,
}

impl AdviceCompletion {
    pub fn saved(&self) -> &SavedTrial {
        &self.saved
    }

    pub fn generation(&self) -> u64 {
        self.control.generation
    }

    pub fn run(&self) -> &AdviceRun {
        self.encoded
            .get()
            .map_or(&self.terminal, |encoded| &encoded.run)
    }

    pub fn result(&self) -> Option<&AdviceResult> {
        self.result.as_ref()
    }

    pub fn operation(&self) -> &OperationId {
        &self.operation
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn failure(&self) -> Option<ErrorCode> {
        self.failure
    }

    pub fn storage_error(&self) -> Option<&HistoryError> {
        self.storage_error.as_ref()
    }

    /// A response can race a cancellation while waiting for the host to join.
    /// Resolve only this run, preserving the measured end and actual start.
    pub fn cancelled(&self, control: &JobControl) -> Result<Self, HistoryError> {
        conflict(
            self.control.same_job(control) && control.is_cancelled() && self.result.is_some(),
        )?;
        let mut terminal = self.sending.clone();
        terminal.ended_at = self.terminal.ended_at;
        fail_run(&mut terminal, ErrorCode::Cancelled, self.started);
        Ok(Self {
            saved: self.saved.clone(),
            sending: self.sending.clone(),
            control: self.control.clone(),
            gate: self.gate.clone(),
            started: self.started,
            operation: self.operation.clone(),
            terminal,
            result: None,
            encoded: OnceLock::new(),
            storage_error: None,
            failure: Some(ErrorCode::Cancelled),
        })
    }

    fn encode(&self) -> Result<(), HistoryError> {
        let Some(result) = &self.result else {
            return Ok(());
        };
        if self.encoded.get().is_some() {
            return Ok(());
        }
        result.validate().map_err(contract_error)?;
        results::check_advice_result(self.saved.trial(), &self.terminal, result)?;
        let payload: Arc<[u8]> = serde_json::to_vec(result)
            .map_err(|_| error(HistoryErrorKind::InvalidDocument))?
            .into();
        let mut run = self.terminal.clone();
        run.result = Some(BlobRef {
            sha256: hash_bytes(&payload)?,
            bytes: payload.len() as u64,
        });
        run.validate().map_err(contract_error)?;
        self.encoded
            .set(Encoded { run, payload })
            .map_err(|_| error(HistoryErrorKind::Conflict))
    }

    fn check_adoption(&self) -> Result<(), HistoryError> {
        conflict(self.result.is_none() || (!self.control.is_cancelled() && !self.gate.cancelled()))
    }
}

fn received(value: EvaluationResult) -> AdviceResult {
    let feedback = value.feedback;
    AdviceResult {
        schema_version: 1,
        assessment: match feedback.assessment {
            Assessment::Assessed => AdviceAssessment::Assessed,
            Assessment::ReferenceMismatch => AdviceAssessment::ReferenceMismatch,
            Assessment::Unassessable => AdviceAssessment::Unassessable,
        },
        heard_text: feedback.heard_text,
        summary: feedback.summary,
        strengths: feedback.strengths,
        improvements: feedback
            .improvements
            .into_iter()
            .map(|item| AdviceImprovement {
                reference_excerpt: item.reference_excerpt,
                observation: item.observation,
                practice: item.practice,
            })
            .collect(),
        unassessable_reason: feedback.unassessable_reason,
        requested_model: value.requested_model,
        requested_effort: value.requested_effort,
        actual_model: value.actual_model,
        actual_effort: value.actual_effort,
        usage: value.usage.map(|usage| AdviceUsage {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
        }),
    }
}

fn fail_run(run: &mut AdviceRun, code: ErrorCode, started: bool) {
    run.state = AdviceRunState::Failed;
    run.send = if started {
        SendCertainty::MayHaveBeenSent
    } else {
        SendCertainty::NotSent
    };
    // ErrorCode is a closed enum with snake_case unit names. No provider
    // message, HTTP body or credential-store text is an input to this field.
    let serde_json::Value::String(code) = serde_json::json!(code) else {
        unreachable!("ErrorCode must serialize as a unit variant");
    };
    run.failure = Some(FailureCode {
        domain: FailureDomain::Advice,
        code,
    });
}

/// Run on a dedicated worker, without a writer. The host must join it before
/// adopting a result; an abandoned handle is never evidence of a clean stop.
pub fn dispatch_advice(started: StartedAdvice) -> AdviceCompletion {
    let gate = started.control();
    if started.control.is_cancelled() {
        gate.cancel();
    }
    let (sent, outcome) = if started
        .worker
        .verify_sending(&started.saved, &started.run)
        .is_err()
    {
        (false, Err(ErrorCode::InvalidState))
    } else {
        let reply = dispatch_once(started.proof);
        (reply.started, reply.result.map_err(|e| e.code()))
    };
    let mut terminal = started.run.clone();
    terminal.ended_at = Some(recorded_now());
    let (result, failure) = match outcome {
        Ok(value) => {
            let result = received(value);
            terminal.send = SendCertainty::ResponseReceived;
            terminal.state = match result.assessment {
                AdviceAssessment::Assessed => AdviceRunState::Assessed,
                AdviceAssessment::ReferenceMismatch => AdviceRunState::ReferenceMismatch,
                AdviceAssessment::Unassessable => AdviceRunState::Unassessable,
            };
            (Some(result), None)
        }
        Err(code) => {
            fail_run(&mut terminal, code, sent);
            (None, Some(code))
        }
    };
    let mut completion = AdviceCompletion {
        saved: started.saved,
        sending: started.run,
        control: started.control,
        gate,
        started: sent,
        operation: started.terminal,
        terminal,
        result,
        encoded: OnceLock::new(),
        storage_error: None,
        failure,
    };
    // Preserve the typed result even if encoding or hashing is unavailable.
    completion.storage_error = completion.encode().err();
    completion
}

impl HistoryWorker {
    fn verify_sending(
        &self,
        saved: &SavedTrial,
        run: &AdviceRun,
    ) -> Result<SavedTrial, HistoryError> {
        conflict(saved.directory == self.storage.dir)?;
        let latest = self.load_saved(saved.trial_id())?;
        conflict(latest.target == saved.target && latest.trial.input == saved.trial.input)?;
        let actual = HistoryReader::new(&self.storage).read_advice(latest.trial(), &run.id)?;
        conflict(run.state == AdviceRunState::Sending && &actual.run == run)?;
        Ok(latest)
    }

    pub fn advice_terminal_attempt(
        &self,
        completion: &AdviceCompletion,
    ) -> Result<SaveAttempt, HistoryError> {
        completion.check_adoption()?;
        let latest = self.verify_sending(&completion.saved, &completion.sending)?;
        #[cfg(test)]
        advice_tests::event(AdviceJobPoint::BeforeAssembly)?;
        self.check_work_budget(0, 0)?;
        completion.encode()?;
        let run = completion.run().clone();
        related(
            run.ended_at
                .is_some_and(|at| at.utc_millis >= run.started_at.utc_millis),
        )?;
        let target = latest.target.clone();
        let request = match completion.encoded.get() {
            Some(encoded) => FrozenHistoryRequest::new(
                HistoryMutation::CompleteAdviceRun { target, run },
                vec![encoded.payload.clone()],
            )?,
            None => {
                FrozenHistoryRequest::new(HistoryMutation::AddAdviceRun { target, run }, vec![])?
            }
        };
        let attempt = self.at_current(completion.operation.clone(), request)?;
        conflict(attempt.base() == Some(latest.root()))?;
        completion.check_adoption()?;
        Ok(attempt)
    }
}
