//! One owner per WordApp. Only joining a finished worker transfers its output
//! back to the host. Hiding a view never cancels a worker or a pending write.
use super::{backup_ui::RestoreRuntimeEvidence, controls::Button, *};
use std::{
    rc::Rc,
    sync::atomic::AtomicU64,
    thread::{Builder, JoinHandle},
};
use wordweave5::audio_history::{jobs::*, *};
pub(super) mod ui;
#[cfg(test)]
pub(super) use ui::ui_test_support;

const LOST: &str = "音声履歴の処理の終了を確認できません。";
const BUSY: &str = "音声履歴の処理または確認が残っています。";
const SAVE_ERROR: &str = "音声履歴を保存できませんでした。保存だけ再試行できます。";
const WRITE_STOP: &str =
    "保存状態を確認できず書き込みを停止しています。未保存の内容を保持しています。";
const RETAINED_AUDIO_LIMIT: usize = 6 * 1024 * 1024 + 11_520_044;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Estimate,
    Original,
    Prepare,
    Measure,
    Terminal,
    Recovery,
}

struct Active {
    target: Target,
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
    Resolve(TrialId, RunId, InterruptedResolution),
    Recovered(SaveAttempt),
}

enum Work {
    Withdrawn,
    Estimate(ui::InputDraft),
    Save(Box<Write>),
    Prepare(SavedTrial),
    Measure(StartedLocal, Option<PathBuf>),
    Inspect(TrialId, RunId),
    Interrupted(Option<InterruptedCursor>),
    Confirm(Review, InterruptedChoice, RecordedAt),
    Recover(RecoveryApproval, Vec<Arc<[u8]>>),
    Page(Option<OperationId>),
}

enum Returned {
    Estimate(Result<ui::Quote, HistoryError>),
    Saved(Box<Write>, PersistReport),
    Prepared(Result<StartedLocal, LocalStop>),
    Measured(LocalCompletion),
    Inspected(Result<Review, HistoryError>),
    Page(Result<RecoveryOverview, HistoryError>),
    Interrupted(Result<InterruptedPage, HistoryError>),
    Rejected(HistoryError),
}

impl Work {
    fn target(&self) -> Target {
        match self {
            Self::Prepare(saved) => Target::trial(saved.trial_id()),
            Self::Measure(started, _) => Target::run(started.saved().trial_id(), &started.run().id),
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
                _ => Phase::Recovery,
            },
            Self::Prepare(_) => Phase::Prepare,
            Self::Measure(..) => Phase::Measure,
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
    fn target(&self) -> Target {
        match self {
            Self::Draft(_) => Target::default(),
            Self::Original(attempt) | Self::Running(attempt) | Self::Recovered(attempt) => {
                attempt.identity().into()
            }
            // Confirmation issues a new attempt. Never disclose the previous
            // operation ID as the new authorization.
            Self::Duplicate(..) => Target::default(),
            Self::Terminal(t) => Target {
                operation: t.attempt.as_ref().map(|a| a.operation().clone()),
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
            Self::Terminal(terminal) => {
                if terminal.attempt.is_none() {
                    terminal.attempt = Some(worker.terminal_attempt(&terminal.completion)?);
                }
                return Ok(worker.persist(terminal.attempt.as_ref().unwrap(), flag));
            }
            Self::Resolve(trial, run, resolution) => {
                return Ok(worker.resolve_interrupted(trial, run, resolution, flag));
            }
            _ => {}
        }
        match self {
            Self::Original(attempt) | Self::Running(attempt) | Self::Recovered(attempt) => {
                Ok(worker.persist(attempt, flag))
            }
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
        jobs.advance();
        if id.is_none() {
            jobs.lose("History owner identity exhausted");
        }
        (jobs, id)
    }

    fn lose(&mut self, reason: &'static str) {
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
        } else if self.epoch == u64::MAX || self.generation == u64::MAX {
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

    pub(super) fn restored(&mut self) {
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
    pub(super) fn observe_history_jobs(&self) -> HistoryObservation {
        let j = &self.history_jobs;
        HistoryObservation {
            owner: j.id,
            epoch: j.epoch,
            busy: j.active.is_some()
                || j.writer_pending
                || j.unconfirmed
                || j.review.is_some()
                || j.exit != Exit::Open,
            unsaved: j.pending.is_some() || j.deferred_persist || j.progress_failed,
            loss: j.first_loss.or_else(|| {
                j.registration_issue(&self.restore_runtime_evidence, self.history_owner)
            }),
        }
    }

    fn allow_history(&self, retry: bool) -> Result<(), String> {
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
        if self.backup_confirmation_open()
            || j.active.is_some()
            || (j.exit != Exit::Open && !(retry && j.exit == Exit::Confirm))
            || (!retry && (j.pending.is_some() || j.writer_pending || j.deferred_persist))
        {
            return Err(BUSY.into());
        }
        Ok(())
    }

    fn begin_history(&mut self, work: Work, analyze: bool) -> Result<(), String> {
        self.allow_history(false)?;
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
            || !matches!(j.pending.as_deref(), Some(Write::Original(_)))
        {
            return Err(BUSY.into());
        }
        let Write::Original(attempt) = *j.pending.take().unwrap() else {
            unreachable!()
        };
        let prompt = j.duplicate.take().unwrap();
        self.spawn_history(
            Work::Save(Box::new(Write::Duplicate(attempt, prompt, at))),
            None,
        )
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
        let Some(a) = j.active.as_mut() else {
            return Err("処理中の履歴がありません。".into());
        };
        if !a.cancelled {
            a.cancelled = true;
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
        j.writer_pending |= phase != Phase::Measure;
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
        let write = worker.observe_next_write();
        let control = shared.unwrap_or_else(|| JobControl::new(j.generation, RETAINED_AUDIO_LIMIT));
        // An already-cancelled prepare may have committed Running just before
        // cancellation. L still needs the original control to finalize it.
        let cancelled = phase == Phase::Measure && control.save_flag().load(Ordering::Acquire);
        let generation = if cancelled {
            j.generation - 1
        } else {
            j.generation
        };
        let token = control.clone();
        let (tx, rx) = mpsc::channel::<Work>();
        #[cfg(test)]
        if std::mem::take(&mut j.hooks.fail_spawn) {
            return self.history_not_started(work);
        }
        #[cfg(test)]
        let hooks = j.hooks.worker.clone();
        let handle = Builder::new().name("audio-history".into()).spawn(move || {
            #[cfg(all(test, debug_assertions))]
            let _scope = test_support::enter(&hooks);
            let work = rx.recv().expect("registered history work");
            let result = work.run(&mut worker, &token);
            // Include residual objects and intents even after a failed write.
            // An inventory failure cannot undo an independently verified commit.
            let quota = matches!(
                phase,
                Phase::Original | Phase::Prepare | Phase::Terminal | Phase::Recovery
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
            Phase::Recovery => "回復対象を確認中です。",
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
        let j = &mut self.history_jobs;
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
                self.local.committed(&saved, &write);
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
                    Write::Running(_) => {
                        "実行記録を確認しました。履歴で中断状態を確認してください。"
                    }
                    _ => "履歴を確認しました。",
                };
                let analyze = std::mem::take(&mut self.continue_analysis)
                    && !cancelled
                    && matches!(write.as_ref(), Write::Original(_));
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
                self.duplicate = Some(prompt);
                self.pending = Some(write);
                self.status =
                    "同じ音声が保存されています。別の試行として保存するか確認してください。";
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
                if cancelled && !self.unconfirmed {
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
            .unwrap_or_default()
    }

    fn exit_risk(&self) -> bool {
        self.active.is_some()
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
    }

    pub(super) fn stop_on_exit(&mut self) {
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
                j.duplicate = None;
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
        if matches!(j.exit, Exit::Retrying | Exit::Stopping(_)) && j.active.is_none() {
            let acknowledged = match j.exit {
                Exit::Stopping(loss) => loss == disclosure.loss,
                Exit::Retrying => disclosure.loss == ExitLoss::default(),
                _ => false,
            };
            if !acknowledged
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
                        if ui.add(Button::new("終了を取り消す").wrap()).clicked() {
                            action = Some(ExitAction::Cancel);
                        }
                        if ui
                            .add_enabled(
                                j.pending.is_some()
                                    && j.duplicate.is_none()
                                    && j.first_loss.is_none()
                                    && self.fatal.is_none(),
                                Button::new("保存だけ再試行").wrap(),
                            )
                            .clicked()
                        {
                            action = Some(ExitAction::Retry);
                        }
                        if ui
                            .add_enabled(
                                j.can_discard(),
                                Button::new("破棄して終了").wrap(),
                            )
                            .clicked()
                        {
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
        pub(super) worker: Arc<WorkerHooks>,
        pub(super) normal_saves: usize,
    }

    #[derive(Default)]
    pub(super) struct WorkerHooks {
        gate: Mutex<Option<Gate>>,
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
                Event::WriterHeld => hooks.reach(TestPhase::WriterHeld),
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

    pub(super) fn completed(hooks: &WorkerHooks, result: &Returned) {
        if matches!(result, Returned::Measured(_)) {
            hooks.reach(TestPhase::CompletionSent);
        }
    }

    pub(in crate::app) fn install(app: &mut WordApp, gate: Option<Gate>, fault: Fault) {
        if app.backup_confirmation_open() || app.history_jobs.active.is_some() {
            return;
        }
        let hooks = &mut app.history_jobs.hooks;
        *hooks.worker.gate.lock().unwrap() = gate;
        hooks.fail_spawn = matches!(fault, Fault::SpawnOnce);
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
            posts: None,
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
