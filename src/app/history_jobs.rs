//! One owner per WordApp. Only joining a finished worker transfers its output
//! back to the host. Hiding a view revokes unclaimed advice confirmation
//! while keeping accepted sends and pending writes alive.
use super::audio_history_ui::{
    self, Browser, ConfirmationCommand, ConfirmationDraft, SavedTrialAction, ViewStamp,
};
use super::{backup_ui::RestoreRuntimeEvidence, controls::Button, *};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::AtomicU64,
    thread::{Builder, JoinHandle},
};
use wordweave5::audio_history::{jobs::*, *};
use wordweave5::qwen_reading::{
    saved::{AdviceClaim, AdviceContext, AdviceControl, PreparedAdvice},
    PreparedId,
};
pub(super) mod ui;

impl WordApp {
    pub(super) fn register_history_browse_transition(&mut self) -> bool {
        self.history_jobs.advance()
    }

    pub(super) fn finish_history_browse_transition(&mut self, result: Result<(), &'static str>) {
        match result {
            Ok(()) => {
                self.history_jobs.advance();
            }
            Err(reason) => self.history_jobs.lose(reason),
        }
    }

    pub(super) fn history_browse_admission(&self) -> Result<bool, &'static str> {
        let j = &self.history_jobs;
        if let Some(reason) = j
            .first_loss
            .or_else(|| j.registration_issue(&self.restore_runtime_evidence, self.history_owner))
        {
            return Err(reason);
        }
        if self.backup_confirmation_open() || j.exit != Exit::Open {
            return Ok(false);
        }
        // Sending has already finished decoding. Measure/Prepare may still
        // charge their whole audio budget and the browser verifies originals.
        Ok(j.active
            .as_ref()
            .is_none_or(|active| active.phase == Phase::AdviceDispatch))
    }

    #[cfg(test)]
    pub(super) fn history_browse_writer_counter(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        self.history_jobs.hooks.worker.writer_acquisitions.clone()
    }

    pub(super) fn close_unclaimed_history_advice_for_browse(&mut self) {
        self.hide_unclaimed_advice();
    }

    #[cfg(test)]
    pub(super) fn history_recovery_overview(&self) -> Option<&RecoveryOverview> {
        self.history_jobs.page.as_ref()
    }

    fn open_expired_confirmation(&mut self, operation: &OperationId) -> Result<(), String> {
        if self.qwen_dialog.is_some() {
            return Err("録音画面を閉じた後、音読履歴から対象の試行を開いてください。".into());
        }
        let overview = self
            .history_jobs
            .page
            .as_ref()
            .ok_or("回復候補を確認し直してください。")?;
        let storage = self.storage.as_ref().ok_or("保存先を確認してください。")?;
        let root = wordweave5::store::ProgressHistoryHead
            .read_current(storage)
            .map_err(|err| ui::explain(err.kind))?;
        if overview.root() != root.as_ref() || self.progress.audio_history != root {
            return Err("保存済みの版が変わりました。回復候補を確認し直してください。".into());
        }
        let expired = overview
            .expired_confirmation(operation)
            .ok_or("回復候補を確認し直してください。")?
            .clone();
        self.history_jobs.page = None;
        self.open_audio_history();
        self.open_audio_history_trial(expired.trial)?;
        self.history_jobs
            .browser
            .guide_reconfirmation(expired.kind == ConfirmationKind::Practice);
        Ok(())
    }

    pub(super) fn start_history_browse_action(
        &mut self,
        stamp: ViewStamp,
        key: DetailKey,
        action: SavedTrialAction,
    ) -> Result<(), String> {
        self.begin_history(Work::HistoryTarget(stamp, key, action), false)
    }

    pub(super) fn start_history_confirmation(
        &mut self,
        key: DetailKey,
        command: ConfirmationCommand,
    ) -> Result<(), String> {
        if self.progress.audio_history.as_ref() != Some(&key.root) {
            return Err("保存済みの版が変わりました。確認をやり直してください。".into());
        }
        let draft = if matches!(command, ConfirmationCommand::Practice { .. }) {
            self.history_jobs.browser.draft.clone().map(Box::new)
        } else {
            None
        };
        self.begin_history(
            Work::Save(Box::new(Write::ConfirmDraft(key, command, draft))),
            false,
        )
    }

    fn adopt_history_target(
        &mut self,
        stamp: ViewStamp,
        key: DetailKey,
        action: SavedTrialAction,
        loaded: Result<SavedTrial, HistoryError>,
        cancelled: bool,
    ) {
        if cancelled
            || self.progress.audio_history.as_ref() != Some(&key.root)
            || !self.history_jobs.browser.accepts(&stamp, &key)
        {
            return;
        }
        let result = loaded
            .map_err(|err| ui::explain(err.kind).to_owned())
            .and_then(|saved| match action {
                SavedTrialAction::Reanalyze => self.start_analysis(saved),
                SavedTrialAction::PrepareAdvice => {
                    self.select_saved_advice(saved.clone());
                    self.prepare_saved_advice(saved)
                }
            });
        if let Err(reason) = result {
            self.history_jobs.browser.notice = Some(reason);
        }
    }
}

pub(super) fn history_confirmation_time() -> RecordedAt {
    ui::now()
}
pub(super) use ui::advice::show_result as show_saved_advice_result;
pub(super) fn history_analysis_summary(report: &acoustic_analysis::AnalysisReport) -> String {
    ui::summary(report)
}

pub(super) fn history_analysis_state(state: AnalysisRunState) -> &'static str {
    match state {
        AnalysisRunState::Running => "解析の結果が確定していません。",
        AnalysisRunState::Complete => "解析済み",
        AnalysisRunState::Partial => "一部の指標は利用できません。",
        AnalysisRunState::Failed => "解析に失敗しました。",
        AnalysisRunState::Cancelled => "解析を取り消しました。",
        AnalysisRunState::TimedOut => "解析が時間切れになりました。",
        AnalysisRunState::Interrupted => "解析は中断しました。",
    }
}

pub(super) fn history_exclusion_reason(reason: compare::ExclusionReason) -> String {
    use compare::{Condition, ExclusionReason::*};
    let condition = |name| match name {
        Condition::ReferenceText => "例文",
        Condition::ReferenceVersion => "例文の版",
        Condition::ReferenceSource => "教材の識別子",
        Condition::Goal => "目標の版",
        Condition::Library => "解析ライブラリ",
        Condition::Metrics => "指標の版",
        Condition::Profile => "解析設定",
        Condition::Preprocessing => "前処理の版",
        Condition::Engine => "解析エンジン",
        Condition::EngineBinary => "解析エンジンの実行ファイル",
        Condition::EngineScript => "解析スクリプトの版",
        Condition::Decoder => "復号器",
        Condition::DecoderBinary => "復号器の実行ファイル",
        Condition::Format => "音声形式",
        Condition::Rate => "サンプルレート",
        Condition::Channels => "チャンネル数",
        Condition::CaptureConfirmation => "収録条件の確認",
        Condition::Device => "機器",
        Condition::Distance => "距離",
        Condition::Gain => "ゲイン",
        Condition::Environment => "環境",
    };
    match reason {
        ReferenceAudio => "参考音声",
        Trashed => "ごみ箱",
        RunNotSelected => "解析版を選択していません。",
        AnalysisUnavailable => "解析結果を読み取れません。",
        AnalysisRunning => "解析の結果が確定していません。",
        AnalysisFailed => "解析に失敗しました。",
        AnalysisCancelled => "解析を取り消しました。",
        AnalysisTimedOut => "解析が時間切れになりました。",
        AnalysisInterrupted => "解析は中断しました。",
        MatchUnconfirmed => "例文との一致は未確認です。",
        MatchMismatch => "例文と一致しません。",
        MatchConflict => "例文一致の確認が競合しています。",
        EvidenceUnavailable => "確認根拠を読み取れません。",
        ReferenceSourceUnresolved => "例文の出所を照合できません。",
        AmbiguousDuplicate => "同じ原音のため比較から除外しています。",
        DuplicateScopeIncomplete => "同じ原音の試行を全件確認できません。",
        NoCohortSelected => "比較の基準を選んでください。",
        Unknown(name) => return format!("{}が不明です。", condition(name)),
        Different(name) => return format!("{}が基準と異なります。", condition(name)),
    }
    .into()
}
#[cfg(test)]
pub(super) use ui::ui_test_support;

const LOST: &str = "音声履歴の処理の終了を確認できません。";
const BUSY: &str = "音声履歴の処理または確認が残っています。";
const SAVE_ERROR: &str = "音声履歴を保存できませんでした。保存だけ再試行できます。";
const WRITE_STOP: &str =
    "保存状態を確認できず書き込みを停止しています。未保存の内容を保持しています。";
const RETAINED_AUDIO_LIMIT: usize = 6 * 1024 * 1024 + 11_520_044;

struct AdvicePlayback {
    prepared: PreparedId,
    witness: media::SpeakerWitness,
    stop_requested: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct HistoryObservation {
    owner: u64,
    epoch: u64,
    pub(super) busy: bool,
    pub(super) unsaved: bool,
    pub(super) loss: Option<&'static str>,
}

// The display selection does not participate in adoption. Check the binding
// captured from the verified Running write, then let W/L re-read the head.
struct Expected {
    run: AnalysisRun,
    reference: Sha256,
    active: bool,
}

impl Expected {
    fn accepts(&self, completion: &LocalCompletion) -> bool {
        let run = completion.run();
        let saved = completion.saved();
        self.active
            && saved.trial().trashed_at.is_none()
            && self.run.state == AnalysisRunState::Running
            && &self.run.trial == saved.trial_id()
            && self.run.trial == run.trial
            && self.run.id == run.id
            && &self.run.audio == saved.audio_hash()
            && self.run.audio == run.audio
            && &self.reference == saved.reference_hash()
            && self.run.pcm == run.pcm
            && self.run.profile == run.profile
            && self.run.decoder == run.decoder
            && self.run.started_at == run.started_at
            && self.run.schema_version == run.schema_version
    }
}

struct AdviceExpected {
    run: AdviceRun,
    active: bool,
}

impl AdviceExpected {
    fn accepts(&self, completion: &AdviceCompletion) -> bool {
        let saved = completion.saved();
        let sending = AdviceRun {
            state: AdviceRunState::Sending,
            send: SendCertainty::NotSent,
            ended_at: None,
            result: None,
            failure: None,
            ..completion.run().clone()
        };
        self.active
            && saved.trial().trashed_at.is_none()
            && &self.run.trial == saved.trial_id()
            && &self.run.audio == saved.audio_hash()
            && &self.run.reference == saved.reference_hash()
            && sending == self.run
    }
}

// Only HistoryJobs owns this value. The settings editor can briefly upgrade
// its host's weak reference on the UI thread, never retain a confirmation.
#[derive(Default)]
pub(super) struct AdviceConsent {
    connection: Cell<u64>,
    prepared: RefCell<Option<PreparedAdvice>>,
    gate: RefCell<Option<AdviceControl>>,
}

impl AdviceConsent {
    fn confirming(&self) -> bool {
        self.prepared.borrow().is_some()
    }

    fn stop(&self) {
        self.prepared.take();
        if let Some(gate) = &*self.gate.borrow() {
            gate.cancel();
        }
    }

    fn settings_locked(&self) -> bool {
        self.gate
            .borrow()
            .as_ref()
            .is_some_and(|gate| !gate.started())
    }

    pub(super) fn next_connection_generation(&self) -> Result<u64, qwen_audio::SafeError> {
        use qwen_audio::{ErrorCode, SafeError, SendDisposition};
        if self.settings_locked() {
            return Err(SafeError::new(ErrorCode::Busy, SendDisposition::NotSent));
        }
        let current = self.connection.get();
        if current == 0 || current >= u64::MAX - 1 {
            self.connection.set(u64::MAX);
            self.stop();
            return Err(SafeError::new(
                ErrorCode::InvalidState,
                SendDisposition::NotSent,
            ));
        }
        Ok(current + 1)
    }

    pub(super) fn connection_saved(&self, next: u64) {
        self.connection.set(next);
        self.prepared.take();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Estimate,
    Original,
    Prepare,
    Measure,
    Terminal,
    AdvicePrepare,
    AdviceBegin,
    AdviceDispatch,
    AdviceTerminal,
    Recovery,
    HistoryTarget,
    Confirmation,
}

struct Active {
    target: Target,
    practice_trial: Option<TrialId>,
    write: WriteObservation,
    generation: u64,
    phase: Phase,
    control: JobControl,
    cancelled: bool,
    handle: JoinHandle<WorkerOutput>,
}

struct WorkerOutput {
    result: Returned,
    quota: Option<Result<QuotaLedger, HistoryError>>,
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Target {
    trial: Option<TrialId>,
    run: Option<RunId>,
    operation: Option<OperationId>,
}

impl Target {
    fn trial(trial: &TrialId) -> Self {
        Self {
            trial: Some(trial.clone()),
            ..Self::default()
        }
    }

    fn run(trial: &TrialId, run: &RunId) -> Self {
        Self {
            run: Some(run.clone()),
            ..Self::trial(trial)
        }
    }

    fn operation(operation: &OperationId) -> Self {
        Self {
            operation: Some(operation.clone()),
            ..Self::default()
        }
    }
}

impl From<WriteIdentity> for Target {
    fn from(id: WriteIdentity) -> Self {
        Self {
            trial: Some(id.trial),
            run: id.run,
            operation: Some(id.operation),
        }
    }
}

struct Terminal {
    completion: LocalCompletion,
    control: JobControl,
    attempt: Option<SaveAttempt>,
}

struct AdviceTerminal {
    completion: AdviceCompletion,
    attempt: Option<SaveAttempt>,
}

struct Review {
    trial: TrialId,
    run: RunId,
    plan: InterruptedPlan,
}

// Only a write can be retained for a retry. Neither StartedLocal nor a
// continuation to analysis can be reconstructed from a receipt.
enum Write {
    Draft(SaveDraft),
    Original(SaveAttempt),
    Duplicate(SaveAttempt, DuplicatePrompt, RecordedAt),
    Running(SaveAttempt),
    Terminal(Box<Terminal>),
    Sending(SaveAttempt),
    AdviceTerminal(Box<AdviceTerminal>),
    Resolve(TrialId, RunId, InterruptedResolution),
    Recovered(SaveAttempt),
    ConfirmDraft(
        DetailKey,
        ConfirmationCommand,
        Option<Box<ConfirmationDraft>>,
    ),
    Confirmation(SaveAttempt, Option<Box<ConfirmationDraft>>),
    ConfirmationDuplicate(
        SaveAttempt,
        DuplicatePrompt,
        RecordedAt,
        Option<Box<ConfirmationDraft>>,
    ),
}

enum Work {
    Withdrawn,
    Estimate(ui::InputDraft),
    Save(Box<Write>),
    Prepare(SavedTrial),
    Measure(StartedLocal, Option<PathBuf>),
    PrepareAdvice(
        SavedTrial,
        AdviceContext,
        Arc<dyn qwen_audio::CredentialStore>,
        Option<Arc<dyn qwen_audio::Transport>>,
    ),
    BeginAdvice(Box<AdviceClaim>),
    DispatchAdvice(Box<StartedAdvice>),
    Inspect(TrialId, RunId),
    Interrupted(Option<InterruptedCursor>),
    Confirm(Review, InterruptedChoice, RecordedAt),
    Recover(RecoveryApproval, Vec<Arc<[u8]>>),
    Page(Option<OperationId>),
    HistoryTarget(ViewStamp, DetailKey, SavedTrialAction),
}

enum Returned {
    Estimate(Result<ui::Quote, HistoryError>),
    Saved(Box<Write>, PersistReport),
    Prepared(Result<StartedLocal, LocalStop>),
    Measured(LocalCompletion),
    AdvicePrepared(Result<Box<AdvicePreparation>, AdviceStop>),
    AdviceUnavailable,
    AdviceBegan(Result<Box<StartedAdvice>, AdviceStop>),
    AdviceDispatched(Box<AdviceCompletion>),
    Inspected(Result<Review, HistoryError>),
    Page(Result<RecoveryOverview, HistoryError>),
    Interrupted(Result<InterruptedPage, HistoryError>),
    Rejected(HistoryError),
    HistoryTarget(
        ViewStamp,
        DetailKey,
        SavedTrialAction,
        Result<SavedTrial, HistoryError>,
    ),
}

impl Work {
    fn target(&self) -> Target {
        match self {
            Self::Prepare(saved) => Target::trial(saved.trial_id()),
            Self::Measure(started, _) => Target::run(started.saved().trial_id(), &started.run().id),
            Self::PrepareAdvice(saved, ..) => Target::trial(saved.trial_id()),
            Self::BeginAdvice(claim) => Target::trial(claim.saved().trial_id()),
            Self::DispatchAdvice(started) => {
                Target::run(started.saved().trial_id(), &started.run().id)
            }
            Self::Save(write) => write.target(),
            Self::Inspect(trial, run) => Target::run(trial, run),
            Self::Confirm(review, choice, _) => Target {
                operation: match choice {
                    InterruptedChoice::Recover(op)
                    | InterruptedChoice::RecoverWithPayload(op, _) => Some(op.clone()),
                    _ => None,
                },
                ..Target::run(&review.trial, &review.run)
            },
            Self::Recover(review, _) => Target::operation(&review.candidate().operation),
            Self::HistoryTarget(_, key, _) => Target::trial(&key.target.id),
            Self::Withdrawn | Self::Page(_) | Self::Estimate(_) | Self::Interrupted(_) => {
                Target::default()
            }
        }
    }

    fn phase(&self) -> Phase {
        match self {
            Self::Withdrawn => unreachable!("withdrawal has no work to register"),
            Self::Estimate(_) => Phase::Estimate,
            Self::Save(write) => match write.as_ref() {
                Write::Draft(_) | Write::Original(_) | Write::Duplicate(..) => Phase::Original,
                Write::Running(_) => Phase::Prepare,
                Write::Terminal(_) => Phase::Terminal,
                Write::Sending(_) => Phase::AdviceBegin,
                Write::AdviceTerminal(_) => Phase::AdviceTerminal,
                Write::ConfirmDraft(..)
                | Write::Confirmation(..)
                | Write::ConfirmationDuplicate(..) => Phase::Confirmation,
                _ => Phase::Recovery,
            },
            Self::Prepare(_) => Phase::Prepare,
            Self::Measure(..) => Phase::Measure,
            Self::PrepareAdvice(..) => Phase::AdvicePrepare,
            Self::BeginAdvice(_) => Phase::AdviceBegin,
            Self::DispatchAdvice(_) => Phase::AdviceDispatch,
            Self::HistoryTarget(..) => Phase::HistoryTarget,
            _ => Phase::Recovery,
        }
    }

    fn run(self, worker: &mut HistoryWorker, control: &JobControl) -> Returned {
        let mut write = match self {
            Self::Estimate(draft) => return Returned::Estimate(ui::estimate(worker, draft)),
            Self::Withdrawn => {
                return Returned::Rejected(HistoryError {
                    kind: HistoryErrorKind::Busy,
                })
            }
            Self::Save(write) => write,
            Self::Prepare(saved) => {
                return Returned::Prepared(worker.prepare_local(&saved, control))
            }
            Self::Measure(started, praat) => {
                return Returned::Measured(measure_local(started, praat, control));
            }
            Self::PrepareAdvice(saved, context, store, transport) => {
                #[cfg(not(test))]
                let transport = transport.or_else(|| {
                    qwen_audio::ReqwestTransport::new()
                        .ok()
                        .map(|t| Arc::new(t) as Arc<dyn qwen_audio::Transport>)
                });
                let Some(transport) = transport else {
                    return Returned::AdviceUnavailable;
                };
                return Returned::AdvicePrepared(
                    worker
                        .prepare_advice(&saved, control, context, store, transport)
                        .map(Box::new),
                );
            }
            Self::BeginAdvice(claim) => {
                return Returned::AdviceBegan(worker.begin_advice(*claim, control).map(Box::new))
            }
            Self::DispatchAdvice(started) => {
                return Returned::AdviceDispatched(Box::new(dispatch_advice(*started)))
            }
            Self::Inspect(trial, run) => {
                let plan = worker.inspect_interrupted(&trial, &run);
                return Returned::Inspected(plan.map(|plan| Review { trial, run, plan }));
            }
            Self::Confirm(review, choice, at) => {
                match worker.confirm_interrupted(review.plan, choice, at) {
                    Ok(resolution) => {
                        Box::new(Write::Resolve(review.trial, review.run, resolution))
                    }
                    Err(error) => return Returned::Rejected(error),
                }
            }
            Self::Recover(review, payloads) => match worker.reviewed_recovery(&review, payloads) {
                Ok(attempt) => Box::new(Write::Recovered(attempt)),
                Err(error) => return Returned::Rejected(error),
            },
            Self::Page(after) => return Returned::Page(worker.recovery_overview(after.as_ref())),
            Self::HistoryTarget(stamp, key, action) => {
                let loaded = audio_history_ui::verified_saved(worker, &key);
                return Returned::HistoryTarget(stamp, key, action, loaded);
            }
            Self::Interrupted(cursor) => {
                return Returned::Interrupted(
                    worker.interrupted_page(cursor.as_ref(), control.save_flag()),
                )
            }
        };
        let report = write
            .persist(worker, control)
            .unwrap_or_else(|err| PersistOutcome::Failed(err).into());
        Returned::Saved(write, report)
    }
}

impl Write {
    fn practice_draft(&self) -> Option<&ConfirmationDraft> {
        match self {
            Self::ConfirmDraft(_, ConfirmationCommand::Practice { .. }, Some(draft))
            | Self::Confirmation(_, Some(draft))
            | Self::ConfirmationDuplicate(_, _, _, Some(draft)) => Some(draft),
            _ => None,
        }
    }

    fn target(&self) -> Target {
        match self {
            Self::Draft(_) => Target::default(),
            Self::Original(attempt)
            | Self::Running(attempt)
            | Self::Recovered(attempt)
            | Self::Confirmation(attempt, _) => attempt.identity().into(),
            Self::ConfirmDraft(key, ..) => Target::trial(&key.target.id),
            // Confirmation issues a new attempt. Never disclose the previous
            // operation ID as the new authorization.
            Self::Duplicate(..) | Self::ConfirmationDuplicate(..) => Target::default(),
            Self::Terminal(t) => Target {
                operation: t.attempt.as_ref().map(|a| a.operation().clone()),
                ..Target::run(t.completion.saved().trial_id(), &t.completion.run().id)
            },
            Self::Sending(attempt) => attempt.identity().into(),
            Self::AdviceTerminal(t) => Target {
                operation: Some(t.completion.operation().clone()),
                ..Target::run(t.completion.saved().trial_id(), &t.completion.run().id)
            },
            Self::Resolve(trial, run, resolution) => Target {
                operation: resolution.operation().cloned(),
                ..Target::run(trial, run)
            },
        }
    }

    fn persist(
        &mut self,
        worker: &mut HistoryWorker,
        control: &JobControl,
    ) -> Result<PersistReport, HistoryError> {
        let flag = control.save_flag();
        match self {
            Self::Draft(draft) => *self = Self::Original(worker.freeze(draft.clone())?),
            Self::Duplicate(attempt, prompt, at) => {
                *self = Self::Original(worker.confirm_duplicate(attempt, prompt, *at)?);
            }
            Self::ConfirmDraft(key, command, draft) => {
                let saved = audio_history_ui::verified_saved(worker, key)?;
                let attempt = match command {
                    ConfirmationCommand::Practice {
                        performed_at,
                        speaker_checked,
                        time_checked,
                    } => worker.practice_attempt(
                        &saved,
                        *performed_at,
                        Some(*speaker_checked),
                        Some(*time_checked),
                    )?,
                    ConfirmationCommand::Match {
                        heard,
                        confirmed_at,
                    } => worker.match_attempt(&saved, heard, *confirmed_at)?,
                };
                *self = Self::Confirmation(attempt, draft.take());
            }
            Self::ConfirmationDuplicate(attempt, prompt, at, draft) => {
                *self = Self::Confirmation(
                    worker.confirm_duplicate(attempt, prompt, *at)?,
                    draft.take(),
                );
            }
            Self::Terminal(terminal) => {
                if terminal.attempt.is_none() {
                    terminal.attempt = Some(worker.terminal_attempt(&terminal.completion)?);
                }
                return Ok(worker.persist(terminal.attempt.as_ref().unwrap(), flag));
            }
            Self::AdviceTerminal(terminal) => {
                if terminal.attempt.is_none() {
                    terminal.attempt = Some(worker.advice_terminal_attempt(&terminal.completion)?);
                }
                return Ok(worker.persist(terminal.attempt.as_ref().unwrap(), flag));
            }
            Self::Sending(attempt) => return Ok(worker.persist(attempt, flag)),
            Self::Resolve(trial, run, resolution) => {
                return Ok(worker.resolve_interrupted(trial, run, resolution, flag));
            }
            _ => {}
        }
        match self {
            Self::Original(attempt)
            | Self::Running(attempt)
            | Self::Recovered(attempt)
            | Self::Confirmation(attempt, _) => Ok(worker.persist(attempt, flag)),
            _ => unreachable!("write must have an immutable request"),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct ExitLoss {
    progress_failed: bool,
    study_audio: bool,
    qwen_audio: bool,
    recording: bool,
    qwen_recording: bool,
    chat_audio: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ExitDisclosure {
    epoch: u64,
    target: Target,
    loss: ExitLoss,
    unsaved_goal: bool,
}

#[derive(Default, PartialEq, Eq)]
enum Exit {
    #[default]
    Open,
    Confirm,
    Retrying,
    Stopping(ExitLoss),
    Released,
}

#[derive(Default)]
pub(super) struct HistoryJobs {
    local: ui::LocalView,
    pub(super) browser: Browser,
    advice_playback: Option<AdvicePlayback>,
    advice_playback_loss: Option<&'static str>,
    #[cfg(test)]
    pub(super) test_transport:
        Option<Result<Arc<dyn qwen_audio::Transport>, qwen_audio::SafeError>>,
    scope: Option<Rc<RestoreRuntimeEvidence>>,
    id: u64,
    epoch: u64,
    generation: u64,
    first_loss: Option<&'static str>,
    active: Option<Active>,
    expected: Option<Expected>,
    advice: Rc<AdviceConsent>,
    advice_expected: Option<Box<AdviceExpected>>,
    last_advice: Option<(TrialId, RunId)>,
    advice_error: Option<qwen_audio::ErrorCode>,
    writer_pending: bool,
    deferred_persist: bool,
    unconfirmed: bool,
    pending: Option<Box<Write>>,
    duplicate: Option<DuplicatePrompt>,
    review: Option<Review>,
    page: Option<RecoveryOverview>,
    interrupted: Option<InterruptedPage>,
    saved: Option<SavedTrial>,
    continue_analysis: bool,
    praat: Option<PathBuf>,
    job_praat: Option<PathBuf>,
    status: &'static str,
    warning: bool,
    visible: bool,
    exit: Exit,
    disclosed: Option<ExitDisclosure>,
    progress_failed: bool,
    #[cfg(test)]
    hooks: test_support::Hooks,
}

impl HistoryJobs {
    pub(super) fn register(evidence: &Rc<RestoreRuntimeEvidence>) -> (Self, Option<u64>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok();
        let mut jobs = Self {
            id: id.unwrap_or(0),
            scope: Some(evidence.clone()),
            ..Self::default()
        };
        jobs.advice.connection.set(1);
        if evidence.advice_owner.borrow().upgrade().is_some() {
            jobs.lose("Duplicate history advice owner");
        } else {
            evidence.advice_owner.replace(Rc::downgrade(&jobs.advice));
        }
        jobs.advance();
        if id.is_none() {
            jobs.lose("History owner identity exhausted");
        }
        (jobs, id)
    }

    fn lose(&mut self, reason: &'static str) {
        self.advice.stop();
        self.first_loss.get_or_insert(reason);
        if let Some(scope) = &self.scope {
            scope.mark_lost();
        }
        self.continue_analysis = false;
        self.status = LOST;
    }

    fn advance(&mut self) -> bool {
        let Some(scope) = &self.scope else {
            self.lose("History owner missing");
            return false;
        };
        if !scope.history_transition() {
            self.lose("History transition registration failed");
            return false;
        }
        match self.epoch.checked_add(1) {
            Some(n) if n < u64::MAX => self.epoch = n,
            _ => self.lose("History epoch exhausted"),
        }
        self.first_loss.is_none()
    }

    fn invalidate(&mut self) -> bool {
        match self.generation.checked_add(1) {
            Some(n) if n < u64::MAX => self.generation = n,
            _ => self.lose("History generation exhausted"),
        }
        self.advance()
    }

    fn registration_issue(
        &self,
        evidence: &Rc<RestoreRuntimeEvidence>,
        owner: Option<u64>,
    ) -> Option<&'static str> {
        if owner != Some(self.id) || self.id == 0 {
            Some("Unregistered or replaced history owner")
        } else if !self
            .scope
            .as_ref()
            .is_some_and(|scope| Rc::ptr_eq(scope, evidence))
        {
            Some("History owner belongs to a different host")
        } else if !evidence
            .advice_owner
            .borrow()
            .upgrade()
            .is_some_and(|owner| Rc::ptr_eq(&owner, &self.advice))
        {
            Some("Unregistered history advice owner")
        } else if self.epoch == u64::MAX
            || self.generation == u64::MAX
            || !(1..u64::MAX).contains(&self.advice.connection.get())
        {
            Some("History generation unavailable")
        } else {
            None
        }
    }

    fn set_saved(&mut self, saved: SavedTrial, progress: &mut Progress) {
        progress.audio_history = Some(saved.root().clone());
        self.saved = Some(saved);
        self.page = None;
        self.interrupted = None;
        self.review = None;
    }

    fn set_advice_saved(&mut self, saved: SavedTrial, progress: &mut Progress) {
        if self
            .saved
            .as_ref()
            .is_none_or(|shown| shown.trial_id() == saved.trial_id())
        {
            self.set_saved(saved, progress);
        } else {
            progress.audio_history = Some(saved.root().clone());
        }
    }

    pub(super) fn needs_repaint(&self) -> bool {
        self.active.is_some()
            || self.browser.outstanding()
            || self.browser.wants_read()
            || self.advice_playback.as_ref().is_some_and(|p| {
                let evidence = p.witness.observation();
                !evidence.failed() && !evidence.released()
            })
    }

    pub(super) fn restored(&mut self) {
        if let Err(reason) = self.browser.restored() {
            self.lose(reason);
        }
        self.advice.stop();
        self.advice_expected = None;
        self.last_advice = None;
        self.advice_error = None;
        self.advice_playback = None;
        self.local = ui::LocalView::default();
        self.saved = None;
        self.review = None;
        self.page = None;
        self.interrupted = None;
        self.visible = false;
        self.status = "";
        self.warning = false;
        self.expected = None;
        self.job_praat = None;
        self.invalidate();
    }
}

impl WordApp {
    pub(super) fn pending_practice_trial(&self) -> Option<&TrialId> {
        let j = &self.history_jobs;
        j.active
            .as_ref()
            .and_then(|active| active.practice_trial.as_ref())
            .or_else(|| {
                j.pending
                    .as_deref()
                    .and_then(Write::practice_draft)
                    .map(ConfirmationDraft::trial_id)
            })
    }

    pub(super) fn observe_history_jobs(&self) -> HistoryObservation {
        let j = &self.history_jobs;
        let preview = j.advice_playback.as_ref().map(|p| p.witness.observation());
        HistoryObservation {
            owner: j.id,
            epoch: j.epoch,
            busy: self.history_playback.busy()
                || j.browser.outstanding()
                || j.active.is_some()
                || j.advice.confirming()
                || j.advice.gate.borrow().is_some()
                || preview.is_some_and(|o| !o.released())
                || j.writer_pending
                || j.unconfirmed
                || j.review.is_some()
                || j.exit != Exit::Open,
            unsaved: j.pending.is_some()
                || j.deferred_persist
                || j.progress_failed
                || j.browser.unsaved()
                || !j.local.goal().is_empty(),
            loss: self
                .history_playback
                .loss
                .or(j.first_loss.or(j.advice_playback_loss))
                .or(preview
                    .filter(|o| o.failed())
                    .map(|_| "Advice preview release unknown"))
                .or_else(|| {
                    j.registration_issue(&self.restore_runtime_evidence, self.history_owner)
                }),
        }
    }

    pub(super) fn history_worker_has_media_allocations(&self) -> bool {
        let j = &self.history_jobs;
        j.active.is_some()
            || j.pending.is_some()
            || j.writer_pending
            || j.duplicate.is_some()
            || j.advice.gate.borrow().is_some()
    }

    pub(super) fn history_playback_retained_bytes(&self) -> Option<usize> {
        let prepared = self.history_jobs.advice.prepared.borrow();
        let controller = self
            .qwen_dialog
            .as_ref()
            .and_then(|d| d.controller.selected_audio());
        let mut allocations = std::collections::HashSet::new();
        let mut bytes = Some(0usize);
        let mut charge = |buffer: &[u8], capacity: usize| {
            if capacity != 0 && allocations.insert(buffer.as_ptr()) {
                bytes = bytes.and_then(|size| size.checked_add(capacity));
            }
        };
        for wav in self
            .wav
            .iter()
            .chain(self.unsaved_chat_audio.iter().map(|(_, wav)| wav))
        {
            charge(wav, wav.capacity());
        }
        if let Some(dialog) = &self.qwen_dialog {
            if let Some(raw) = &dialog.raw_audio {
                charge(raw, raw.capacity());
            }
            if let Some(selection) = dialog.history_retained_audio() {
                charge(selection.bytes(), selection.bytes().len());
                charge(selection.playback_wav(), selection.playback_wav().len());
            }
        }
        for audio in controller
            .as_ref()
            .into_iter()
            .chain(prepared.as_ref().and_then(PreparedAdvice::audio))
        {
            charge(audio.bytes(), audio.bytes().len());
            charge(audio.playback_wav(), audio.playback_wav().len());
        }
        bytes
    }

    fn allow_history(&self, retry: bool) -> Result<(), String> {
        self.allow_history_action(retry, false)
    }

    fn allow_history_action(&self, retry: bool, claiming: bool) -> Result<(), String> {
        self.check_history_action(retry, claiming, false)
    }

    fn allow_history_goal_edit(&self) -> Result<(), String> {
        let j = &self.history_jobs;
        if j.unconfirmed || j.duplicate.is_some() {
            return Err(BUSY.into());
        }
        self.check_history_action(false, false, true)
    }

    fn check_history_action(
        &self,
        retry: bool,
        claiming: bool,
        allow_estimate: bool,
    ) -> Result<(), String> {
        let j = &self.history_jobs;
        if self.observe_history_jobs().loss.is_some() {
            return Err(LOST.into());
        }
        if self
            .storage
            .as_ref()
            .is_some_and(Storage::progress_writes_blocked)
        {
            return Err(WRITE_STOP.into());
        }
        if self.fatal.is_some() || self.storage.is_none() {
            return Err("書き込みを停止しています。保存先を確認してください。".into());
        }
        let editing_during_estimate = allow_estimate
            && j.active
                .as_ref()
                .is_some_and(|a| a.phase == Phase::Estimate);
        if self.backup_confirmation_open()
            || self.history_playback.busy()
            || (j.active.is_some() && !editing_during_estimate)
            || (!claiming && j.advice.confirming())
            || j.advice.gate.borrow().is_some()
            || (j.exit != Exit::Open && !(retry && j.exit == Exit::Confirm))
            || (!retry
                && (j.pending.is_some()
                    || (j.writer_pending && !editing_during_estimate)
                    || j.deferred_persist))
        {
            return Err(BUSY.into());
        }
        Ok(())
    }

    fn begin_history(&mut self, work: Work, analyze: bool) -> Result<(), String> {
        self.allow_history(false)?;
        if self.history_jobs.browser.read_pending()
            && matches!(
                work,
                Work::Prepare(_) | Work::PrepareAdvice(..) | Work::HistoryTarget(..)
            )
        {
            return Err("履歴の読取りが終わってから、もう一度実行してください。".into());
        }
        let j = &mut self.history_jobs;
        if !j.invalidate() {
            return Err(LOST.into());
        }
        j.visible = true;
        j.continue_analysis = analyze;
        j.job_praat = j.praat.clone();
        j.review = None;
        j.page = None;
        j.interrupted = None;
        j.local.issue = None;
        j.advice_error = None;
        j.expected = None;
        self.spawn_history(work, None)
    }

    pub(super) fn start_save(
        &mut self,
        draft: SaveDraft,
        then_analyze: bool,
    ) -> Result<(), String> {
        self.begin_history(Work::Save(Box::new(Write::Draft(draft))), then_analyze)
    }

    pub(super) fn start_analysis(&mut self, saved: SavedTrial) -> Result<(), String> {
        self.begin_history(Work::Prepare(saved), false)
    }

    pub(super) fn prepare_saved_advice(&mut self, saved: SavedTrial) -> Result<(), String> {
        self.allow_history(false)?;
        if self.qwen_settings.is_some() {
            return Err("接続設定を閉じてから送信内容を確認してください。".into());
        }
        let j = &mut self.history_jobs;
        let context = AdviceContext {
            input_generation: j.generation.checked_add(1).ok_or(LOST)?,
            connection_generation: j.advice.connection.get(),
            editing: false,
        };
        #[cfg(test)]
        let transport = j.hooks.transport.clone();
        #[cfg(not(test))]
        let transport = None;
        self.begin_history(
            Work::PrepareAdvice(saved, context, self.qwen_store.clone(), transport),
            false,
        )
    }

    pub(super) fn send_saved_advice(
        &mut self,
        id: PreparedId,
        shown: &SavedTrial,
    ) -> Result<(), String> {
        self.allow_history_action(false, true)?;
        self.restore_runtime_evidence
            .check_history_output_available()?;
        self.stop_advice_before_claim(id)?;
        let j = &mut self.history_jobs;
        let context = AdviceContext {
            input_generation: j.generation,
            connection_generation: j.advice.connection.get(),
            editing: self.qwen_settings.is_some(),
        };
        let mut pending = j
            .advice
            .prepared
            .take()
            .ok_or("送信内容を確認し直してください。")?;
        let claim = match pending.claim_advice(id, shown, context) {
            Ok(claim) => claim,
            Err(error) => {
                if pending.preview().is_some() {
                    j.advice.prepared.replace(Some(pending));
                } else {
                    j.invalidate();
                }
                return Err(error.message().into());
            }
        };
        if !j.invalidate() {
            return Err(LOST.into());
        }
        j.advice.gate.replace(Some(claim.control()));
        self.spawn_history(Work::BeginAdvice(Box::new(claim)), None)
    }

    pub(super) fn inspect_interrupted(&mut self, trial: TrialId, run: RunId) -> Result<(), String> {
        self.begin_history(Work::Inspect(trial, run), false)
    }

    pub(super) fn resolve_interrupted(
        &mut self,
        choice: InterruptedChoice,
        at: RecordedAt,
    ) -> Result<(), String> {
        self.allow_history(false)?;
        let review = self
            .history_jobs
            .review
            .take()
            .ok_or("中断記録を再確認してください。")?;
        self.begin_history(Work::Confirm(review, choice, at), false)
    }

    pub(super) fn recovery_page(&mut self, after: Option<OperationId>) -> Result<(), String> {
        self.begin_history(Work::Page(after), false)
    }

    fn interrupted_page(&mut self, after: Option<InterruptedCursor>) -> Result<(), String> {
        self.begin_history(Work::Interrupted(after), false)
    }

    fn recover_history(
        &mut self,
        review: RecoveryApproval,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<(), String> {
        self.begin_history(Work::Recover(review, payloads), false)
    }

    pub(super) fn confirm_history_duplicate(&mut self, at: RecordedAt) -> Result<(), String> {
        self.allow_history(true)?;
        let j = &mut self.history_jobs;
        if j.exit != Exit::Open
            || j.duplicate.is_none()
            || !matches!(
                j.pending.as_deref(),
                Some(Write::Original(_) | Write::Confirmation(..))
            )
        {
            return Err(BUSY.into());
        }
        let prompt = j.duplicate.take().unwrap();
        let write = match *j.pending.take().unwrap() {
            Write::Original(attempt) => Write::Duplicate(attempt, prompt, at),
            Write::Confirmation(attempt, draft) => {
                j.continue_analysis = false;
                Write::ConfirmationDuplicate(attempt, prompt, at, draft)
            }
            _ => unreachable!(),
        };
        self.spawn_history(Work::Save(Box::new(write)), None)
    }

    pub(super) fn retry_save(&mut self) -> Result<(), String> {
        self.allow_history(true)?;
        let j = &mut self.history_jobs;
        if j.duplicate.is_some() {
            return Err("同じ音声の試行を確認してください。".into());
        }
        let write = j.pending.take().ok_or("保存待ちの履歴がありません。")?;
        j.continue_analysis = false;
        self.spawn_history(Work::Save(write), None)
    }

    pub(super) fn cancel_current(&mut self) -> Result<(), String> {
        let j = &mut self.history_jobs;
        if j.advice.prepared.take().is_some() {
            j.invalidate();
            j.status = "送信確認を取り消しました。未送信です。";
            return Ok(());
        }
        let Some(a) = j.active.as_mut() else {
            return Err("処理中の履歴がありません。".into());
        };
        if !a.cancelled {
            a.cancelled = true;
            j.advice.stop();
            a.control.cancel();
            j.continue_analysis = false;
            j.status = "取り消しを要求しました。処理の終了と保存内容を確認しています。";
            j.invalidate();
        }
        Ok(())
    }

    // Register ownership and writer occupancy before starting the thread.
    // Hand over the non-Clone request only after successful spawn.
    fn spawn_history(&mut self, work: Work, shared: Option<JobControl>) -> Result<(), String> {
        let j = &mut self.history_jobs;
        debug_assert!(j.active.is_none());
        let phase = work.phase();
        j.writer_pending |= !matches!(
            phase,
            Phase::Measure | Phase::AdvicePrepare | Phase::AdviceDispatch | Phase::HistoryTarget
        );
        if !j.advance() {
            return self.history_not_started(work);
        }
        let Some(mut worker) = self
            .storage
            .as_ref()
            .and_then(|s| HistoryWorker::for_store(s).ok())
        else {
            return self.history_not_started(work);
        };
        let target = work.target();
        let practice_trial = match &work {
            Work::Save(write) => write.practice_draft().map(|draft| draft.trial_id().clone()),
            _ => None,
        };
        let write = worker.observe_next_write();
        let control = shared.unwrap_or_else(|| JobControl::new(j.generation, RETAINED_AUDIO_LIMIT));
        // An already-cancelled prepare may have committed Running just before
        // cancellation. L still needs the original control to finalize it.
        let cancelled = matches!(phase, Phase::Measure | Phase::AdviceDispatch)
            && control.save_flag().load(Ordering::Acquire);
        let generation = if cancelled {
            j.generation - 1
        } else {
            j.generation
        };
        let token = control.clone();
        let (tx, rx) = mpsc::channel::<Work>();
        #[cfg(test)]
        if std::mem::take(&mut j.hooks.fail_spawn)
            || (phase == Phase::AdviceDispatch && std::mem::take(&mut j.hooks.fail_dispatch_spawn))
        {
            return self.history_not_started(work);
        }
        #[cfg(test)]
        let hooks = j.hooks.worker.clone();
        let handle = Builder::new().name("audio-history".into()).spawn(move || {
            #[cfg(all(test, debug_assertions))]
            let _scope = test_support::enter(&hooks);
            let work = rx.recv().expect("registered history work");
            #[cfg(test)]
            test_support::starting(&hooks, &work);
            let result = work.run(&mut worker, &token);
            // Include residual objects and intents even after a failed write.
            // An inventory failure cannot undo an independently verified commit.
            let quota = matches!(
                phase,
                Phase::Original
                    | Phase::Prepare
                    | Phase::Terminal
                    | Phase::Recovery
                    | Phase::Confirmation
                    | Phase::AdviceBegin
                    | Phase::AdviceTerminal
            )
            .then(|| worker.quota());
            #[cfg(test)]
            test_support::completed(&hooks, &result);
            WorkerOutput { result, quota }
        });
        let Ok(handle) = handle else {
            return self.history_not_started(work);
        };
        j.active = Some(Active {
            target,
            practice_trial,
            write,
            generation,
            phase,
            control,
            cancelled,
            handle,
        });
        j.status = match phase {
            Phase::Estimate => j.status,
            Phase::Original => "原音と英文を保存中です。",
            Phase::Prepare => "原音を確認し、解析の実行記録を保存中です。",
            Phase::Measure => "解析中です。",
            Phase::Terminal => "解析結果を保存中です。",
            Phase::AdvicePrepare => "送信内容の確認に使う保存済みの音声と英文を準備中です。",
            Phase::AdviceBegin => "Qwen評価の実行記録を保存中です。",
            Phase::AdviceDispatch => {
                "Qwen評価を実行中です。取消し後も送信や課金が行われる場合があります。"
            }
            Phase::AdviceTerminal => "Qwen評価の結果または実行記録を保存中です。",
            Phase::Recovery => "回復対象を確認中です。",
            Phase::HistoryTarget => "保存済みの試行を確認中です。",
            Phase::Confirmation => "確認の内容を保存中です。",
        };
        if !j.advance() {
            j.active.as_ref().unwrap().control.cancel();
            if let Work::Save(write) = work {
                j.pending = Some(write);
            }
            let _ = tx.send(Work::Withdrawn);
            return Err(LOST.into());
        }
        if let Err(err) = tx.send(work) {
            if let Work::Save(write) = err.0 {
                j.pending = Some(write);
            }
            j.lose("History worker lost before request transfer");
            return Err(LOST.into());
        }
        Ok(())
    }

    fn history_not_started(&mut self, work: Work) -> Result<(), String> {
        let j = &mut self.history_jobs;
        j.continue_analysis = false;
        j.status = "処理を開始できませんでした。保存済みの履歴は残っています。";
        match work {
            Work::Save(write) => j.pending = Some(write),
            Work::BeginAdvice(_) => {
                j.advice.gate.take();
                j.advice_expected = None;
                j.status = "Qwen評価を開始できませんでした。未送信です。";
            }
            Work::DispatchAdvice(started) => {
                // Sending is already durable. The untransferred proof lets us
                // resolve that exact run without guessing from a disk record.
                let Ok((completion, control)) = started.into_not_started() else {
                    j.lose("Missing evidence of advice dispatch refusal");
                    return Err(LOST.into());
                };
                let cancelled = control.save_flag().load(Ordering::Acquire);
                let generation = completion.generation();
                if generation.checked_add(u64::from(cancelled)) != Some(j.generation) {
                    j.lose("Unmatched unstarted advice generation");
                    return Err(LOST.into());
                }
                let next = j.adopt(
                    Returned::AdviceDispatched(Box::new(completion)),
                    generation,
                    control,
                    cancelled,
                    &mut self.progress,
                );
                if let Some((Work::Save(write), _)) = next {
                    if j.first_loss.is_none() && self.fatal.is_none() {
                        return self.spawn_history(Work::Save(write), None);
                    }
                    j.pending = Some(write);
                }
            }
            Work::Measure(started, _) => {
                // No engine ran. Preserve the committed Running for explicit resolution.
                j.set_saved(started.saved().clone(), &mut self.progress);
                j.status = "解析を開始できませんでした。履歴で中断記録を確認してください。";
            }
            _ => {}
        }
        j.advance();
        let error = j.status;
        self.release_history_writer();
        Err(error.into())
    }

    fn release_history_writer(&mut self) {
        let j = &mut self.history_jobs;
        // A stopped storage layer is distinct from a worker that still holds
        // the gate. Keep unknown stops and unconfirmed commits fenced.
        if j.first_loss.is_none() && !j.unconfirmed {
            j.writer_pending = false;
        }
        if self
            .storage
            .as_ref()
            .is_some_and(Storage::progress_writes_blocked)
        {
            j.status = WRITE_STOP;
            j.progress_failed = true;
            self.fatal.get_or_insert_with(|| WRITE_STOP.into());
            return;
        }
        if j.first_loss.is_some() || j.unconfirmed {
            return;
        }
        if std::mem::take(&mut j.deferred_persist) && self.dirty {
            self.persist();
            if self.dirty {
                // A failed deferred save must still be visible when deciding
                // whether to release a close request in this very frame.
                self.history_jobs.deferred_persist = true;
                self.history_jobs.progress_failed = true;
            }
        }
    }

    pub(super) fn poll_history_jobs(&mut self) {
        self.poll_history_playback();
        let j = &mut self.history_jobs;
        let retired_preview = j
            .advice_playback
            .as_ref()
            .filter(|playback| {
                let evidence = playback.witness.observation();
                !evidence.failed()
                    && evidence.released()
                    && !j
                        .advice
                        .prepared
                        .borrow()
                        .as_ref()
                        .and_then(PreparedAdvice::preview)
                        .is_some_and(|preview| preview.id == playback.prepared)
            })
            .map(|playback| playback.prepared);
        if let Some(prepared) = retired_preview {
            j.advice_playback = None;
            j.local.clear_advice_playback(prepared);
            j.advance();
        }
        if let Some(issue) =
            j.registration_issue(&self.restore_runtime_evidence, self.history_owner)
        {
            j.lose(issue);
            if let Some(active) = &j.active {
                active.control.cancel();
            }
        }
        if !j.active.as_ref().is_some_and(|a| a.handle.is_finished()) {
            return;
        }
        let Active {
            generation,
            control,
            handle,
            cancelled,
            ..
        } = j.active.take().unwrap();
        let Ok(WorkerOutput { result, quota }) = handle.join() else {
            j.lose("History worker panicked");
            return;
        };
        if !j.advance() {
            return;
        }
        let current = if cancelled {
            generation.checked_add(1)
        } else {
            Some(generation)
        };
        if current != Some(j.generation) {
            j.lose("History generation mismatch");
            return;
        }
        if let Some(quota) = quota {
            j.local.latest_quota = Some(quota);
        }
        let result = match result {
            Returned::HistoryTarget(stamp, key, action, loaded) => {
                self.release_history_writer();
                self.adopt_history_target(stamp, key, action, loaded, cancelled);
                return;
            }
            result => result,
        };
        let next = j.adopt(result, generation, control, cancelled, &mut self.progress);
        j.advance();
        self.release_history_writer();
        if let Some((work, shared)) = next {
            if self.history_jobs.first_loss.is_some() || self.fatal.is_some() {
                let _ = self.history_not_started(work);
            } else {
                let _ = self.spawn_history(work, shared);
            }
        }
    }
}

// A continuation exists only on the UI stack, between adoption and dispatch.
// The worker cannot give itself a second execution permit.
type Next = Option<(Work, Option<JobControl>)>;

impl HistoryJobs {
    fn adopt(
        &mut self,
        result: Returned,
        generation: u64,
        control: JobControl,
        cancelled: bool,
        progress: &mut Progress,
    ) -> Next {
        match result {
            Returned::Estimate(quote) => {
                self.local.quoted(quote, cancelled);
                None
            }
            Returned::Saved(write, report) => self.adopt_write(write, report, cancelled, progress),
            Returned::AdviceUnavailable => {
                self.status = "Qwen評価の接続を準備できませんでした。未送信です。";
                None
            }
            Returned::AdvicePrepared(Ok(preparation)) => {
                self.warning |= preparation.cleanup_warning;
                let prepared = preparation.prepared;
                if cancelled || !self.visible {
                    self.status = "Qwen評価の準備を取り消しました。未送信です。";
                } else if prepared.context().input_generation != generation {
                    self.lose("Unmatched history advice preparation");
                } else if prepared.context().connection_generation != self.advice.connection.get() {
                    self.status = "接続設定が変わりました。送信内容を確認し直してください。";
                } else {
                    self.advice.prepared.replace(Some(prepared));
                    self.status = "送信前に音声と英文を確認してください。";
                }
                None
            }
            Returned::AdvicePrepared(Err(stop)) | Returned::AdviceBegan(Err(stop)) => {
                self.advice.gate.take();
                self.warning |= stop.cleanup_warning();
                if !stop.stopped() {
                    self.lose("History advice decoder stop unknown");
                    return None;
                }
                if let Some(saved) = stop.saved() {
                    self.set_advice_saved(saved.clone(), progress);
                }
                self.unconfirmed = matches!(&stop.cause, AdviceFailure::Unconfirmed(_));
                self.local.issue = match &stop.cause {
                    AdviceFailure::History(error) | AdviceFailure::Unconfirmed(error) => {
                        Some(error.kind)
                    }
                    _ => None,
                };
                self.status = match &stop.cause {
                    AdviceFailure::Unconfirmed(_) => "Qwen評価は未送信です。実行記録の確定を確認できません。保存だけ再試行してください。",
                    AdviceFailure::Qwen(code) => {
                        self.advice_error = Some(*code);
                        "Qwen評価を開始できませんでした。未送信です。"
                    }
                    _ if stop.saved().is_some() => "Qwen評価は未送信です。履歴で中断した実行記録を確認してください。",
                    _ if cancelled => "Qwen評価を取り消しました。未送信です。",
                    _ => "Qwen評価を開始できませんでした。未送信です。",
                };
                if self.unconfirmed || !cancelled {
                    self.pending = stop
                        .into_retry()
                        .map(|attempt| Box::new(Write::Sending(attempt)));
                }
                None
            }
            Returned::AdviceBegan(Ok(started)) => {
                self.warning |= started.cleanup_warning();
                self.set_advice_saved(started.saved().clone(), progress);
                self.advice_expected = Some(Box::new(AdviceExpected {
                    run: started.run().clone(),
                    active: started.saved().trial().trashed_at.is_none(),
                }));
                // Even when cancellation raced the commit, the same gate and
                // control must resolve the verified Sending without a POST.
                Some((Work::DispatchAdvice(started), Some(control)))
            }
            Returned::AdviceDispatched(mut completion) => {
                let gate = self.advice.gate.take();
                if !gate.is_some_and(|g| g.started() == completion.started())
                    || !self
                        .advice_expected
                        .take()
                        .is_some_and(|e| e.accepts(&completion))
                    || completion.generation() != generation
                {
                    self.lose("Unmatched history advice completion");
                    return None;
                }
                if cancelled && completion.result().is_some() {
                    let Ok(cancelled) = completion.cancelled(&control) else {
                        self.lose("Cancellation not bound to the original Sending");
                        return None;
                    };
                    *completion = cancelled;
                }
                self.local.issue = completion.storage_error().map(|e| e.kind);
                let write = Box::new(Write::AdviceTerminal(Box::new(AdviceTerminal {
                    completion: *completion,
                    attempt: None,
                })));
                // A received result now belongs to the host. Cancelling this
                // write may defer persistence but cannot revoke that result.
                if self.local.issue.is_some() {
                    self.pending = Some(write);
                    self.status = SAVE_ERROR;
                    return None;
                }
                Some((Work::Save(write), None))
            }
            Returned::Prepared(Ok(started)) => {
                self.set_saved(started.saved().clone(), progress);
                self.expected = Some(Expected {
                    run: started.run().clone(),
                    reference: started.saved().reference_hash().clone(),
                    active: started.saved().trial().trashed_at.is_none(),
                });
                // The same cancelled control causes L to finalize the Running
                // without initializing the analyzer. Keep its original generation.
                Some((
                    Work::Measure(started, self.job_praat.clone()),
                    Some(control),
                ))
            }
            Returned::Prepared(Err(stop)) => {
                self.local.issue = match &stop.cause {
                    LocalFailure::History(e) | LocalFailure::Unconfirmed(e) => Some(e.kind),
                    _ => None,
                };
                self.warning |= stop.cleanup_warning();
                if !stop.stopped() {
                    self.lose("History decoder or analysis process stop unknown");
                    return None;
                }
                if stop.running().is_some() {
                    let completion = stop.into_completion().unwrap();
                    self.set_saved(completion.saved().clone(), progress);
                    return self.finish_local(completion, control, cancelled);
                }
                self.unconfirmed = matches!(&stop.cause, LocalFailure::Unconfirmed(_));
                self.status = match &stop.cause {
                    LocalFailure::Unconfirmed(_) => {
                        "実行記録の保存を確認できません。保存だけ再試行してください。"
                    }
                    LocalFailure::History(err) if err.kind == HistoryErrorKind::Busy => {
                        "中断した処理があります。履歴で確認してください。"
                    }
                    LocalFailure::Analysis(acoustic_analysis::AnalysisErrorKind::TimedOut) => {
                        "解析の準備が時間切れになりました。"
                    }
                    _ if cancelled => "解析を取り消しました。原音は保存済みです。",
                    _ => "解析を開始できませんでした。原音は保存済みです。",
                };
                if self.unconfirmed || !cancelled {
                    self.pending = stop.into_retry().map(|a| Box::new(Write::Running(a)));
                }
                None
            }
            Returned::Measured(completion) => {
                self.warning |= completion.cleanup_warning();
                if !completion.stopped() {
                    self.lose("History analysis process stop unknown");
                    return None;
                }
                if !self.expected.take().is_some_and(|e| e.accepts(&completion))
                    || completion.generation() != generation
                {
                    self.lose("Unmatched history completion");
                    return None;
                }
                self.finish_local(completion, control, cancelled)
            }
            Returned::Inspected(Ok(review)) if !cancelled => {
                self.review = Some(review);
                self.status = "中断（未確定）。回復候補を確認してください。";
                None
            }
            Returned::Page(Ok(page)) if !cancelled => {
                self.page = Some(page);
                self.status = "回復候補を確認しました。";
                None
            }
            Returned::Interrupted(Ok(page)) if !cancelled => {
                self.interrupted = Some(page);
                self.status = "未確定の実行記録を確認しました。";
                None
            }
            Returned::Rejected(error)
            | Returned::Interrupted(Err(error))
            | Returned::Inspected(Err(error))
            | Returned::Page(Err(error)) => {
                self.local.issue = Some(error.kind);
                self.status = match error.kind {
                    HistoryErrorKind::Conflict => {
                        "回復対象が変わりました。もう一度確認してください。"
                    }
                    _ => "回復対象を確認できませんでした。保存済みの記録は変更していません。",
                };
                None
            }
            _ => {
                self.status = "確認を取り消しました。";
                None
            }
        }
    }

    fn finish_local(
        &mut self,
        completion: LocalCompletion,
        control: JobControl,
        cancelled: bool,
    ) -> Next {
        self.warning |= completion.cleanup_warning();
        if !completion.stopped() {
            self.lose("History process stop unknown");
            return None;
        }
        let shared = (!cancelled).then(|| control.clone());
        let mut terminal = Box::new(Terminal {
            completion,
            control,
            attempt: None,
        });
        if cancelled && !self.cancel_report(&mut terminal) {
            return None;
        }
        let blocked = terminal.completion.storage_error().is_some();
        self.local.issue = terminal.completion.storage_error().map(|e| e.kind);
        let write = Box::new(Write::Terminal(terminal));
        if blocked {
            self.pending = Some(write);
            self.status = SAVE_ERROR;
            return None;
        }
        Some((Work::Save(write), shared))
    }

    fn cancel_report(&mut self, terminal: &mut Terminal) -> bool {
        if terminal.completion.report().is_some() {
            terminal.control.cancel();
            match terminal.completion.cancelled(&terminal.control) {
                Ok(cancelled) => {
                    terminal.completion = cancelled;
                    terminal.attempt = None;
                }
                Err(_) => {
                    self.lose("Cancellation not bound to the original Running");
                    return false;
                }
            }
        }
        true
    }

    fn adopt_write(
        &mut self,
        mut write: Box<Write>,
        report: PersistReport,
        cancelled: bool,
        progress: &mut Progress,
    ) -> Next {
        self.warning |= report.cleanup_warning;
        self.local.issue = match &report.outcome {
            PersistOutcome::Failed(e) | PersistOutcome::Unconfirmed(e) => Some(e.kind),
            _ => None,
        };
        match report.outcome {
            PersistOutcome::Committed(saved) | PersistOutcome::AlreadyTerminal(saved) => {
                if let Write::Confirmation(_, Some(draft)) = write.as_ref() {
                    self.browser.discard_saved_confirmation_draft(draft);
                }
                let advice = matches!(write.as_ref(), Write::Sending(_) | Write::AdviceTerminal(_));
                if !advice {
                    self.local.committed(&saved, &write);
                }
                self.unconfirmed = false;
                self.status = match write.as_ref() {
                    Write::Terminal(t) => match t.completion.run().state {
                        AnalysisRunState::Cancelled => {
                            "解析を取り消しました。原音と取消記録は保存済みです。"
                        }
                        AnalysisRunState::TimedOut => {
                            "解析が時間切れになりました。原音と実行記録は保存済みです。"
                        }
                        AnalysisRunState::Failed => {
                            "解析に失敗しました。原音と実行記録は保存済みです。"
                        }
                        _ if cancelled => "取消し前に解析結果の保存が確定しました。",
                        _ => "原音と解析結果を保存しました。",
                    },
                    Write::Original(_) => "原音と英文を保存しました。",
                    Write::Confirmation(..) => "確認を保存しました。",
                    Write::Sending(_) => "Qwen評価の実行記録を確認しました。自動送信は行いません。中断記録を確認してください。",
                    Write::AdviceTerminal(t) => {
                        let run = t.completion.run();
                        self.last_advice = Some((run.trial.clone(), run.id.clone()));
                        match run.send {
                            SendCertainty::NotSent => "Qwen評価は未送信です。実行記録を保存しました。",
                            SendCertainty::MayHaveBeenSent => "Qwen評価は送信済みの可能性があります。実行記録を保存しました。",
                            _ if cancelled => "取消し前にQwen評価の保存が確定しました。",
                            _ => "Qwen評価の結果を保存しました。履歴の詳細で評価先を確認できます。",
                        }
                    }
                    Write::Running(_) => {
                        "実行記録を確認しました。履歴で中断状態を確認してください。"
                    }
                    _ => "履歴を確認しました。",
                };
                let analyze = std::mem::take(&mut self.continue_analysis)
                    && !cancelled
                    && matches!(write.as_ref(), Write::Original(_));
                if advice {
                    self.set_advice_saved(saved, progress);
                    return None;
                }
                self.set_saved(saved.clone(), progress);
                if analyze {
                    return Some((Work::Prepare(saved), None));
                }
            }
            PersistOutcome::Unconfirmed(_) => {
                self.unconfirmed = true;
                self.pending = Some(write);
                self.continue_analysis = false;
                self.status = "保存の確定を確認できません。保存だけ再試行してください。";
            }
            PersistOutcome::NeedsDuplicateConfirmation(prompt) if !cancelled => {
                self.local
                    .reveal_confirmation_duplicate
                    .set(matches!(write.as_ref(), Write::Confirmation(..)));
                self.duplicate = Some(prompt);
                self.status = if write.practice_draft().is_some() {
                    "同じ原音があります。この試行の練習日時と対象を確認してください。"
                } else {
                    "同じ音声が保存されています。別の試行として保存するか確認してください。"
                };
                self.pending = Some(write);
            }
            PersistOutcome::Failed(error)
                if error.kind == HistoryErrorKind::Conflict
                    && !self.unconfirmed
                    && matches!(write.as_ref(), Write::Recovered(attempt) if attempt.review_unissued()) =>
            {
                self.continue_analysis = false;
                self.status = "回復対象が変わりました。保存の回復候補を確認し直してください。";
            }
            PersistOutcome::Failed(error)
                if error.kind == HistoryErrorKind::Conflict
                    && !self.unconfirmed
                    && matches!(write.as_ref(), Write::Resolve(_, _, resolution) if resolution.requires_review()) =>
            {
                self.continue_analysis = false;
                self.status = "回復対象が変わりました。中断の確認をやり直してください。";
            }
            PersistOutcome::Failed(_)
            | PersistOutcome::CancelledBeforeCommit
            | PersistOutcome::NeedsDuplicateConfirmation(_) => {
                self.continue_analysis = false;
                if cancelled
                    && !self.unconfirmed
                    && !matches!(write.as_ref(), Write::AdviceTerminal(_))
                {
                    if let Write::Terminal(terminal) = write.as_mut() {
                        if terminal.completion.report().is_some() && self.cancel_report(terminal) {
                            return Some((Work::Save(write), None));
                        }
                    } else {
                        self.status = "保存を取り消しました。保存済みの履歴は残っています。";
                        return None;
                    }
                }
                self.pending = Some(write);
                self.status = SAVE_ERROR;
            }
        }
        None
    }
}

enum ExitAction {
    Cancel,
    Retry,
    Discard,
}

impl HistoryJobs {
    // Always identify the live request or the exact retained write. The
    // previously displayed SavedTrial may belong to another practice session.
    fn target(&self) -> Target {
        if let Some(active) = &self.active {
            return active
                .write
                .get()
                .cloned()
                .map(Target::from)
                .unwrap_or_else(|| active.target.clone());
        }
        self.pending
            .as_deref()
            .map(Write::target)
            .or_else(|| {
                self.advice
                    .prepared
                    .borrow()
                    .as_ref()
                    .map(|p| Target::trial(p.saved().trial_id()))
            })
            .unwrap_or_default()
    }

    fn exit_risk(&self) -> bool {
        self.active.is_some()
            || self.browser.outstanding()
            || self.browser.unsaved()
            || !self.local.goal().is_empty()
            || self.advice.confirming()
            || self.pending.is_some()
            || self.writer_pending
            || self.deferred_persist
            || self.progress_failed
            || self.unconfirmed
            || self.first_loss.is_some()
    }

    pub(super) fn writer_pending(&self) -> bool {
        self.writer_pending
    }

    pub(super) fn can_rescue_externally(&self) -> bool {
        self.progress_failed && self.active.is_none() && self.first_loss.is_none()
    }

    pub(super) fn defer_progress_save(&mut self) -> bool {
        if self.writer_pending && !self.deferred_persist {
            self.deferred_persist = true;
            self.advance();
        }
        self.writer_pending
    }

    fn can_discard(&self) -> bool {
        self.first_loss.is_none() && !self.unconfirmed
    }

    pub(super) fn intercept_close(&mut self) -> bool {
        if self.exit == Exit::Open && self.exit_risk() {
            self.exit = Exit::Confirm;
            self.advance();
        }
        self.closing()
    }

    pub(super) fn closing(&self) -> bool {
        self.exit != Exit::Open
    }

    pub(super) fn release_close(&mut self) -> bool {
        if !self.advance() {
            self.exit = Exit::Confirm;
            return false;
        }
        self.exit = Exit::Released;
        true
    }

    fn hide(&mut self) {
        self.visible = false;
        if self.advice.prepared.take().is_some() {
            self.invalidate();
            self.status = "送信確認を閉じました。未送信です。";
        }
        if let Some(active) = self
            .active
            .as_mut()
            .filter(|a| a.phase == Phase::AdvicePrepare && !a.cancelled)
        {
            active.cancelled = true;
            active.control.cancel();
            self.invalidate();
        }
    }

    pub(super) fn stop_on_exit(&mut self) {
        self.advice.stop();
        self.browser.cancel_inflight();
        if !self.browser.drain() {
            self.lose("History reader was not collected on exit");
        }
        if let Some(active) = &self.active {
            active.control.cancel();
        }
    }

    #[cfg(test)]
    pub(super) fn note_progress_commit(&mut self) {
        self.hooks.normal_saves += 1;
    }
}

impl WordApp {
    fn exit_disclosure(&self) -> ExitDisclosure {
        let j = &self.history_jobs;
        let qwen = self
            .qwen_dialog
            .as_ref()
            .map(|d| d.restore_runtime_snapshot());
        ExitDisclosure {
            epoch: j.epoch,
            target: j.target(),
            unsaved_goal: !j.local.goal().is_empty(),
            loss: ExitLoss {
                progress_failed: j.progress_failed,
                study_audio: self.wav.is_some(),
                qwen_audio: qwen
                    .as_ref()
                    .is_some_and(|q| q.has_raw_audio || q.controller.has_audio()),
                recording: self.recorder.is_some(),
                qwen_recording: qwen.as_ref().is_some_and(|q| q.recorder_present),
                chat_audio: self.unsaved_chat_audio.is_some(),
            },
        }
    }

    fn choose_history_exit(&mut self, choice: ExitAction) {
        let current = self.exit_disclosure();
        let j = &mut self.history_jobs;
        if j.exit != Exit::Confirm {
            return;
        }
        // A worker can freeze a new operation while the pointer is down.
        // Only cancelling the exit is safe against a changed disclosure.
        if !matches!(choice, ExitAction::Cancel) && j.disclosed.as_ref() != Some(&current) {
            return;
        }
        j.disclosed = None;
        match choice {
            ExitAction::Cancel => {
                j.exit = Exit::Open;
                j.advance();
            }
            ExitAction::Retry => {
                if self.retry_save().is_ok() {
                    self.history_jobs.exit = Exit::Retrying;
                    self.history_jobs.advance();
                }
            }
            ExitAction::Discard if j.can_discard() => {
                // Discard only the volatile write already named in this prompt.
                // A failure during shutdown creates a new pending write and prompt.
                j.pending = None;
                j.browser.discard_draft();
                j.local.discard_goal();
                j.browser.cancel_inflight();
                j.duplicate = None;
                j.advice.prepared.take();
                j.continue_analysis = false;
                j.exit = Exit::Stopping(current.loss);
                j.advance();
                if j.active.is_some() {
                    let _ = self.cancel_current();
                }
            }
            _ => {}
        }
    }

    // Returns true while the history confirmation owns the frame. No native
    // close event reaches the raw audio dialog until history has released it.
    pub(super) fn history_close_frame(&mut self, ctx: &egui::Context) -> bool {
        let requested = ctx.input(|i| i.viewport().close_requested());
        let j = &mut self.history_jobs;
        if j.exit == Exit::Released {
            return true;
        }
        if j.exit == Exit::Open && (!requested || !j.intercept_close()) {
            return false;
        }
        if requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_unclaimed_advice();
            self.history_jobs.browser.cancel_inflight();
        }
        // The modal replaces render_app and QwenDialog::render. Continue their
        // recorder deadlines and real error handling, without driving send or
        // invoking any of the normal page actions.
        self.poll_recording_limit();
        if let Some(dialog) = &mut self.qwen_dialog {
            dialog.poll_recording_limit();
        }
        let disclosure = self.exit_disclosure();
        let j = &mut self.history_jobs;
        if matches!(j.exit, Exit::Retrying | Exit::Stopping(_))
            && j.active.is_none()
            && !j.browser.outstanding()
        {
            let acknowledged = match j.exit {
                Exit::Stopping(loss) => loss == disclosure.loss,
                Exit::Retrying => disclosure.loss == ExitLoss::default(),
                _ => false,
            };
            if !acknowledged
                || j.browser.unsaved()
                || disclosure.unsaved_goal
                || !j.can_discard()
                || j.writer_pending
                || j.pending.is_some()
                || (j.deferred_persist && !j.progress_failed)
            {
                j.exit = Exit::Confirm;
                j.advance();
            } else {
                if !j.release_close() {
                    ctx.request_repaint();
                    return true;
                }
                if self.handle_close(ctx) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    self.history_jobs.exit = Exit::Open;
                    self.history_jobs.advance();
                }
                return true;
            }
        }
        let disclosure = ExitDisclosure {
            epoch: j.epoch,
            ..disclosure
        };
        j.disclosed = (j.exit == Exit::Confirm).then(|| disclosure.clone());
        let mut action = None;
        let mut repeat = false;
        ctx.input_mut(|input| {
            input.events.retain(|e| {
                if matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        repeat: true,
                        ..
                    }
                ) {
                    repeat = true;
                    return false;
                }
                true
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("終了前に音声履歴を確認");
                ui.label(j.status);
                if j.browser.unsaved() {
                    ui.label("未保存の本人・練習日時の確認入力があります。破棄して終了すると失われます。");
                }
                if disclosure.unsaved_goal {
                    ui.label("未保存の音読目標があります。破棄して終了すると失われます。");
                }
                if let Some(fatal) = &self.fatal {
                    ui.colored_label(Color32::DARK_RED, fatal);
                }
                j.local.show_storage(ui);
                let loss = disclosure.loss;
                if loss.progress_failed {
                    ui.label("通常の保存に失敗しました。未保存の学習記録は破棄して終了すると失われます。終了を取り消し、設定画面で学習記録を書き出してください。");
                }
                if loss.recording || loss.qwen_recording {
                    ui.label("録音中です。破棄して終了すると、未保存の録音は失われます。");
                }
                if loss.study_audio {
                    ui.label("学習中の未保存の録音は、終了すると失われます。");
                }
                if loss.qwen_audio {
                    ui.label("音声評価画面の未保存の音声は、終了すると失われます。");
                }
                if loss.chat_audio {
                    ui.label("会話の未保存の録音は、終了前に会話画面で確認してください。");
                }
                let target = &disclosure.target;
                if let Some(trial) = &target.trial {
                    ui.label(format!("試行 {}", trial.as_str()));
                }
                if let Some(run) = &target.run {
                    ui.label(format!("実行 {}", run.as_str()));
                }
                if let Some(operation) = &target.operation {
                    ui.label(format!("保存操作 {}", operation.as_str()));
                }
                let phase = j.active.as_ref().map(|a| a.phase);
                if phase == Some(Phase::Original)
                    || matches!(
                        j.pending.as_deref(),
                        Some(Write::Original(_) | Write::Duplicate(..) | Write::Draft(_))
                    )
                {
                    ui.label(
                        "未保存の原音と英文は終了すると失われます。保存が確定した履歴は残ります。",
                    );
                } else if phase == Some(Phase::Estimate) {
                    ui.label("容量の確認を中止します。履歴の保存は開始していません。");
                } else if phase == Some(Phase::AdvicePrepare) || j.advice.confirming() {
                    ui.label("送信前の確認を破棄します。未送信です。保存済みの原音と英文は残ります。");
                } else if matches!(phase, Some(Phase::AdviceBegin | Phase::AdviceDispatch | Phase::AdviceTerminal))
                    || matches!(j.pending.as_deref(), Some(Write::Sending(_) | Write::AdviceTerminal(_))) {
                    ui.label("未保存のQwenの助言と実行記録は破棄して終了すると失われます。保存済みの原音と英文、確定済みの結果は残ります。");
                    ui.label("送信を開始した場合、取り消しても送信や課金を止められないことがあります。");
                } else if phase == Some(Phase::Recovery)
                    || matches!(j.pending.as_deref(), Some(Write::Recovered(_) | Write::Resolve(..))) {
                    ui.label("回復処理の未保存の内容は失われます。確定済みの履歴は残ります。");
                } else if j.active.is_some() || j.pending.is_some() {
                    ui.label("未保存の解析結果または実行記録は失われます。保存済みの原音と英文、確定済みの結果は残ります。");
                }
                if j.unconfirmed {
                    ui.label("保存状態が未確定です。再確認が終わるまで終了できません。");
                }
                // A completion may add a new unsaved result while the user is
                // pressing a button. Bind the decision to the displayed state.
                ui.push_id(&disclosure, |ui| {
                    if j.exit == Exit::Confirm {
                        if ui::browser_exit_button(ui, "history-exit-cancel", "終了を取り消す", true) {
                            action = Some(ExitAction::Cancel);
                        }
                        if ui::browser_exit_button(ui, "history-exit-retry", "保存だけ再試行",
                                j.pending.is_some()
                                    && j.duplicate.is_none()
                                    && j.first_loss.is_none()
                                    && self.fatal.is_none(),
                        ) {
                            action = Some(ExitAction::Retry);
                        }
                        if ui::browser_exit_button(ui, "history-exit-discard", "破棄して終了", j.can_discard()) {
                            action = Some(ExitAction::Discard);
                        }
                    } else {
                        ui.label("停止と保存の確認が完了するまでお待ちください。");
                    }
                });
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.choose_history_exit(ExitAction::Cancel);
        } else if let Some(action) = action.filter(|_| !repeat) {
            self.choose_history_exit(action);
        }
        ctx.request_repaint_after(Duration::from_millis(50));
        true
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use super::super::history_jobs_tests::{
        Corruption, ExitChoice, Fault, Gate, Phase as TestPhase, Probe, Retained,
    };
    use super::*;
    use std::sync::{atomic::AtomicUsize, Mutex};

    #[derive(Default)]
    pub(super) struct Hooks {
        pub(super) fail_spawn: bool,
        pub(super) fail_dispatch_spawn: bool,
        pub(super) worker: Arc<WorkerHooks>,
        pub(super) normal_saves: usize,
        pub(super) transport: Option<Arc<dyn qwen_audio::Transport>>,
        posts: Option<Arc<AtomicUsize>>,
    }

    #[derive(Default)]
    pub(super) struct WorkerHooks {
        gate: Mutex<Option<Gate>>,
        pub(super) writer_acquisitions: Arc<AtomicUsize>,
        pub(super) fail_running: AtomicBool,
        fail_terminal: AtomicBool,
        analyses: AtomicUsize,
        decodes: AtomicUsize,
    }

    impl WorkerHooks {
        fn reach(&self, phase: TestPhase) {
            let gate = self.gate.lock().unwrap().take_if(|gate| {
                std::mem::discriminant(&gate.phase) == std::mem::discriminant(&phase)
            });
            if let Some(gate) = gate {
                let _ = gate.entered.send(());
                let _ = gate.release.recv_timeout(Duration::from_secs(12));
            }
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn enter(hooks: &Arc<WorkerHooks>) -> debug_worker::Scope {
        use debug_worker::Event;
        let hooks = hooks.clone();
        debug_worker::observe(move |event| {
            match event {
                Event::WriterHeld => {
                    hooks.writer_acquisitions.fetch_add(1, Ordering::Relaxed);
                    hooks.reach(TestPhase::WriterHeld);
                }
                Event::Decode => {
                    hooks.decodes.fetch_add(1, Ordering::Relaxed);
                }
                Event::Analyze => {
                    hooks.analyses.fetch_add(1, Ordering::Relaxed);
                }
                Event::RunningBeforeCommit => {
                    hooks.reach(TestPhase::RunningBeforeCommit);
                    return hooks.fail_running.swap(false, Ordering::Relaxed);
                }
                Event::RunningAfterCommit => hooks.reach(TestPhase::RunningAfterCommit),
                Event::TerminalBeforeCommit => {
                    hooks.reach(TestPhase::TerminalBeforeCommit);
                    return hooks.fail_terminal.swap(false, Ordering::Relaxed);
                }
                Event::TerminalAfterCommit => hooks.reach(TestPhase::TerminalAfterCommit),
            }
            false
        })
    }

    pub(super) fn starting(hooks: &WorkerHooks, work: &Work) {
        match work {
            Work::PrepareAdvice(..) => hooks.reach(TestPhase::AdvicePrepare),
            Work::BeginAdvice(_) => hooks.reach(TestPhase::AdviceBegin),
            _ => {}
        }
    }

    pub(super) fn completed(hooks: &WorkerHooks, result: &Returned) {
        if matches!(result, Returned::AdviceBegan(Ok(_))) {
            hooks.reach(TestPhase::SendingVerified);
        }
        if matches!(
            result,
            Returned::Measured(_) | Returned::AdviceDispatched(_)
        ) {
            hooks.reach(TestPhase::CompletionSent);
        }
    }

    pub(in crate::app) fn install_advice(
        app: &mut WordApp,
        store: Arc<dyn qwen_audio::CredentialStore>,
        transport: Arc<dyn qwen_audio::Transport>,
    ) {
        assert!(app.history_jobs.active.is_none() && !app.history_jobs.advice.confirming());
        struct Counted(Arc<dyn qwen_audio::Transport>, Arc<AtomicUsize>);
        impl qwen_audio::Transport for Counted {
            fn send<'a>(
                &'a self,
                request: qwen_audio::ProviderRequest,
            ) -> qwen_audio::TransportFuture<'a> {
                self.1.fetch_add(1, Ordering::SeqCst);
                self.0.send(request)
            }
        }
        app.qwen_store = store;
        let hooks = &mut app.history_jobs.hooks;
        let count = hooks.posts.get_or_insert_with(Default::default).clone();
        hooks.transport = Some(Arc::new(Counted(transport, count)));
    }

    pub(in crate::app) fn preview(
        app: &WordApp,
    ) -> Option<wordweave5::qwen_reading::PreparedPreview> {
        app.history_jobs
            .advice
            .prepared
            .borrow()
            .as_ref()?
            .preview()
            .cloned()
    }

    pub(in crate::app) fn connection_generation(app: &WordApp) -> u64 {
        app.history_jobs.advice.connection.get()
    }

    pub(in crate::app) fn connection_overflow(app: &mut WordApp) {
        let owner = &app.history_jobs.advice;
        owner.connection.set(u64::MAX - 1);
        assert!(owner.next_connection_generation().is_err());
    }

    pub(in crate::app) fn settings_locked(app: &WordApp) -> bool {
        app.history_jobs.advice.settings_locked()
    }

    pub(in crate::app) fn install(app: &mut WordApp, gate: Option<Gate>, fault: Fault) {
        if app.backup_confirmation_open() || app.history_jobs.active.is_some() {
            return;
        }
        let hooks = &mut app.history_jobs.hooks;
        *hooks.worker.gate.lock().unwrap() = gate;
        hooks.fail_spawn = matches!(fault, Fault::SpawnOnce);
        hooks.fail_dispatch_spawn = matches!(fault, Fault::DispatchSpawnOnce);
        hooks
            .worker
            .fail_terminal
            .store(matches!(fault, Fault::TerminalSaveOnce), Ordering::Relaxed);
    }

    pub(in crate::app) fn active_target(app: &WordApp) -> Option<(String, Option<String>)> {
        let target = app.history_jobs.target();
        Some((
            target.trial?.as_str().into(),
            target.run.map(|run| run.as_str().into()),
        ))
    }

    pub(in crate::app) fn probe(app: &WordApp) -> Probe {
        let j = &app.history_jobs;
        let measured = &j.hooks.worker;
        let retained = j.pending.as_deref().and_then(|w| {
            if let Write::AdviceTerminal(t) = w {
                let attempt = t.attempt.as_ref()?;
                let run = t.completion.run();
                return Some(Retained {
                    trial: run.trial.as_str().into(),
                    run: run.id.as_str().into(),
                    operation: attempt.operation().as_str().into(),
                    report: serde_json::to_vec(t.completion.result()?).unwrap(),
                    request: serde_json::to_vec(&(attempt.operation(), attempt.request_hash()))
                        .unwrap(),
                });
            }
            let Write::Terminal(t) = w else { return None };
            let attempt = t.attempt.as_ref()?;
            let run = t.completion.run();
            Some(Retained {
                trial: run.trial.as_str().into(),
                run: run.id.as_str().into(),
                operation: attempt.operation().as_str().into(),
                report: serde_json::to_vec(t.completion.report()?).unwrap(),
                request: serde_json::to_vec(&(attempt.operation(), attempt.request_hash()))
                    .unwrap(),
            })
        });
        Probe {
            owner: j.id,
            scope_matches: j
                .registration_issue(&app.restore_runtime_evidence, app.history_owner)
                .is_none(),
            registration_count: usize::from(app.history_owner.is_some()),
            epoch: j.epoch,
            generation: j.generation,
            worker: j.active.is_some(),
            worker_finished: j.active.as_ref().is_some_and(|a| a.handle.is_finished()),
            writer_pending: j.writer_pending,
            deferred_persist: j.deferred_persist,
            first_loss: app.observe_history_jobs().loss.map(str::to_owned),
            cancel_requested: j
                .active
                .as_ref()
                .is_some_and(|a| a.control.save_flag().load(Ordering::Acquire)),
            exit_confirmation: j.exit == Exit::Confirm,
            accepting: app.allow_history(false).is_ok(),
            normal_saves: j.hooks.normal_saves,
            analyses: measured.analyses.load(Ordering::Relaxed),
            decodes: measured.decodes.load(Ordering::Relaxed),
            posts: j
                .hooks
                .posts
                .as_ref()
                .map(|count| count.load(Ordering::SeqCst)),
            retained,
        }
    }

    pub(in crate::app) fn cancel(app: &mut WordApp) {
        app.cancel_current().unwrap();
    }
    pub(in crate::app) fn retry(app: &mut WordApp) -> Result<(), String> {
        app.retry_save()
    }
    pub(in crate::app) fn hide(app: &mut WordApp) {
        app.history_jobs.hide();
    }
    pub(in crate::app) fn choose_exit(app: &mut WordApp, choice: ExitChoice) {
        app.choose_history_exit(match choice {
            ExitChoice::Cancel => ExitAction::Cancel,
            ExitChoice::RetrySave => ExitAction::Retry,
            ExitChoice::Discard => ExitAction::Discard,
        });
    }

    pub(in crate::app) fn corrupt(app: &mut WordApp, fault: Corruption) {
        use Corruption::*;
        let j = &mut app.history_jobs;
        let hash = || Sha256::parse(&"0".repeat(64)).unwrap();
        let id = "00000000-0000-0000-0000-000000000000";
        if let Some(expected) = &mut j.advice_expected {
            match fault {
                Trial => expected.run.trial = TrialId::parse(id).unwrap(),
                Run => expected.run.id = RunId::parse(id).unwrap(),
                OriginalHash => expected.run.audio = hash(),
                ReferenceHash => expected.run.reference = hash(),
                Inactive => expected.active = false,
                _ => (),
            }
            if matches!(fault, Trial | Run | OriginalHash | ReferenceHash | Inactive) {
                return;
            }
        }
        match fault {
            Unregistered => app.history_owner = None,
            ForeignScope => j.scope = Some(Rc::new(RestoreRuntimeEvidence::new_qwen_scope())),
            ForeignOwner => j.id += 1,
            EpochOverflow => {
                j.epoch = u64::MAX;
                j.advance();
            }
            DecoderStopUnknown => j.lose("History decoder or analysis process stop unknown"),
            PraatWaitUnknown => j.lose("History analysis process stop unknown"),
            Trial => j.expected.as_mut().unwrap().run.trial = TrialId::parse(id).unwrap(),
            Run => j.expected.as_mut().unwrap().run.id = RunId::parse(id).unwrap(),
            OriginalHash => j.expected.as_mut().unwrap().run.audio = hash(),
            ReferenceHash => j.expected.as_mut().unwrap().reference = hash(),
            PcmHash => j.expected.as_mut().unwrap().run.pcm = hash(),
            Generation => j.generation += 1,
            Inactive => j.expected.as_mut().unwrap().active = false,
        }
    }

    pub(in crate::app) fn shutdown_and_join(app: &mut WordApp) {
        let j = &mut app.history_jobs;
        j.stop_on_exit();
        if let Some(active) = j.active.take() {
            if let Err(payload) = active.handle.join() {
                std::panic::resume_unwind(payload);
            }
        }
    }
}
