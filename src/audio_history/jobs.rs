//! Persistence and local analysis for a single host-owned job. Retries,
//! recovery and interruption resolution never start a decoder or an engine.

use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use super::{
    closure::{contract_error, related, verify_snapshot, ROOT_CAP},
    mutation::{advice_evidence, conflict},
    recovery::{self, add, io_error, metadata, RecoveryIntent},
    store::{ReviewedIntent, SupersededIntents},
    *,
};
use crate::store::{HistoryCommitOutcome, ProgressHistoryHead};
use qwen_audio::AudioInput;

mod advice;
mod history;
mod interrupted;
mod local;
pub use super::store::{ConfirmationKind, ExpiredConfirmation};
#[cfg(test)]
use advice::AdviceJobPoint;
pub(crate) use advice::FreshSending;
pub use advice::{
    dispatch_advice, AdviceCompletion, AdviceFailure, AdvicePreparation, AdviceStop, StartedAdvice,
};
pub use history::{
    practice_recorded_at, BaselineIssue, CalendarDate, ComparisonBasis, DetailKey,
    HeardOriginalTarget, HistoryCounts, HistoryDateError, HistoryDetail, HistoryPeriod,
    HistoryQuery, HistoryRow, HistoryViewModel, PlaybackInputReport,
};
use interrupted::InterruptedRun;
pub use interrupted::{
    InterruptedCursor, InterruptedPage, OpenRun, OpenRunKind, RecoveryApproval, RecoveryOverview,
};
pub use local::{
    measure_local, JobControl, LocalCompletion, LocalFailure, LocalStop, StartedLocal,
};

// The Windows binary's tests link this library without cfg(test). Scope the
// observer to one debug worker. It sees only event kinds, never request data.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub mod debug_worker {
    use std::cell::RefCell;

    #[derive(Clone, Copy)]
    pub enum Event {
        WriterHeld,
        Decode,
        Analyze,
        RunningBeforeCommit,
        RunningAfterCommit,
        TerminalBeforeCommit,
        TerminalAfterCommit,
    }

    type Observer = Box<dyn Fn(Event) -> bool>;
    thread_local! {
        static OBSERVER: RefCell<Option<Observer>> = const { RefCell::new(None) };
    }

    pub struct Scope(std::marker::PhantomData<std::rc::Rc<()>>);

    impl Drop for Scope {
        fn drop(&mut self) {
            OBSERVER.with(|cell| cell.take());
        }
    }

    pub fn observe(f: impl Fn(Event) -> bool + 'static) -> Scope {
        OBSERVER.with(|cell| {
            assert!(cell.borrow().is_none());
            cell.replace(Some(Box::new(f)));
        });
        Scope(std::marker::PhantomData)
    }

    pub(crate) fn event(event: Event) -> bool {
        OBSERVER.with(|cell| cell.borrow().as_ref().is_some_and(|f| f(event)))
    }
}

#[cfg(test)]
mod advice_tests;
#[cfg(test)]
mod history_tests;

#[cfg(test)]
mod local_tests;

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod jobs_tests;

#[cfg(test)]
struct TestFaults;

#[cfg(test)]
impl HistoryFaults for TestFaults {
    fn check(&self, point: HistoryCheckpoint) -> Result<(), HistoryError> {
        jobs_tests::history_checkpoint(point)?;
        advice_tests::history_checkpoint(point)?;
        local_tests::history_checkpoint(point)
    }
}

#[cfg(test)]
impl crate::store::ProgressFaults for TestFaults {
    fn check(
        &self,
        point: crate::store::ProgressCheckpoint,
    ) -> Result<(), crate::store::ProgressFaultError> {
        jobs_tests::progress_checkpoint(point)?;
        advice_tests::progress_checkpoint(point)?;
        local_tests::progress_checkpoint(point)
    }
}

fn quota_limit() -> HistoryQuota {
    #[cfg(test)]
    if let Some(quota) = advice_tests::test_quota() {
        return quota;
    }
    #[cfg(test)]
    if let Some(quota) = jobs_tests::test_quota() {
        return quota;
    }
    HistoryQuota::v1()
}

fn ids() -> Result<(TrialId, OperationId), HistoryError> {
    #[cfg(test)]
    if let Some(ids) = jobs_tests::test_ids() {
        return Ok(ids);
    }
    Ok((
        TrialId::parse(&uuid::Uuid::new_v4().to_string()).map_err(contract_error)?,
        OperationId::parse(&uuid::Uuid::new_v4().to_string()).map_err(contract_error)?,
    ))
}

fn recorded_now() -> RecordedAt {
    #[cfg(test)]
    if let Some(now) = advice_tests::test_now() {
        return now;
    }
    #[cfg(test)]
    if let Some(now) = local_tests::test_now() {
        return now;
    }
    #[cfg(test)]
    if let Some(now) = jobs_tests::test_now() {
        return now;
    }
    let now = chrono::Local::now();
    RecordedAt {
        utc_millis: now.timestamp_millis(),
        offset_minutes: (now.offset().local_minus_utc() / 60) as i16,
    }
}

pub struct HistoryWorker {
    storage: Storage,
    next_write: Option<WriteObservation>,
}

// Display identities only. The observation carries no payload, completion
// signal or authority to publish, commit, recover or execute an operation.
#[derive(Clone)]
pub struct WriteObservation(Arc<std::sync::OnceLock<WriteIdentity>>);

impl WriteObservation {
    pub fn get(&self) -> Option<&WriteIdentity> {
        self.0.get()
    }
}

#[derive(Clone)]
pub struct WriteIdentity {
    pub trial: TrialId,
    pub run: Option<RunId>,
    pub operation: OperationId,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DraftMetadata {
    pub source: SourceTag,
    pub reference: String,
    pub origin: Origin,
    pub warnings: Vec<CaptureWarning>,
    pub capture: CaptureProfile,
    pub claim: PracticeClaim,
}

#[derive(Clone)]
pub struct SaveDraft {
    audio: AudioInput,
    metadata: DraftMetadata,
    goal: Option<String>,
}

impl SaveDraft {
    pub fn new(audio: AudioInput, metadata: DraftMetadata) -> Result<Self, HistoryError> {
        metadata.source.validate().map_err(contract_error)?;
        metadata.capture.validate().map_err(contract_error)?;
        metadata.claim.validate().map_err(contract_error)?;
        if metadata.reference.trim().is_empty()
            || metadata.reference.chars().count() > 10_000
            || matches!(
                metadata.claim,
                PracticeClaim::Practice {
                    duplicate_confirmed: true,
                    ..
                }
            )
            || match metadata.origin {
                Origin::CapturedWav => {
                    audio.wire_format() != "wav"
                        || audio.info().frames > u64::from(audio.info().sample_rate) * 30
                        || metadata.warnings.len() > 1
                }
                Origin::Imported => !metadata.warnings.is_empty(),
            }
        {
            return Err(error(HistoryErrorKind::InvalidDocument));
        }
        Ok(Self {
            audio,
            metadata,
            goal: None,
        })
    }

    pub fn with_goal(mut self, goal: Option<String>) -> Result<Self, HistoryError> {
        self.goal = goal.filter(|text| !text.is_empty());
        if let Some(text) = &self.goal {
            if text.chars().take(1_001).count() > 1_000 {
                return Err(error(HistoryErrorKind::LimitExceeded));
            }
            if text.trim().is_empty() {
                return Err(error(HistoryErrorKind::InvalidDocument));
            }
        }
        Ok(self)
    }
}

pub struct SaveAttempt {
    directory: PathBuf,
    operation: OperationId,
    base: Option<RootRef>,
    request: FrozenHistoryRequest,
    recovered: bool,
    review: Option<Box<ReviewedIntent>>,
    // Once the pointer might have committed, retries are readback-only.
    confirm_only: AtomicBool,
}

impl SaveAttempt {
    pub fn review_unissued(&self) -> bool {
        self.review.as_ref().is_some_and(|review| review.unissued())
    }

    fn receipt_lookup(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|review| review.candidate.state == RecoveryState::AlreadyCommitted)
    }
    pub fn identity(&self) -> WriteIdentity {
        let mutation = self.request.mutation();
        WriteIdentity {
            trial: mutation.affected().clone(),
            run: match mutation {
                HistoryMutation::AddAnalysisRun { run, .. } => Some(run.id.clone()),
                HistoryMutation::AddAdviceRun { run, .. }
                | HistoryMutation::CompleteAdviceRun { run, .. } => Some(run.id.clone()),
                _ => None,
            },
            operation: self.operation.clone(),
        }
    }

    pub fn operation(&self) -> &OperationId {
        &self.operation
    }

    pub fn request_hash(&self) -> &Sha256 {
        self.request.request_hash()
    }

    pub fn base(&self) -> Option<&RootRef> {
        self.base.as_ref()
    }
}

#[derive(Clone)]
pub struct SavedTrial {
    directory: PathBuf,
    root: RootRef,
    target: TrialTarget,
    trial: TrialRevision,
    advice_view: Result<Option<Arc<AdviceView>>, HistoryError>,
}

impl SavedTrial {
    pub fn trial_id(&self) -> &TrialId {
        &self.target.id
    }

    pub fn target(&self) -> &TrialTarget {
        &self.target
    }

    pub fn audio_hash(&self) -> &Sha256 {
        &self.trial.input.audio.original.sha256
    }

    pub fn reference_hash(&self) -> &Sha256 {
        &self.trial.input.reference.sha256
    }

    pub fn root(&self) -> &RootRef {
        &self.root
    }

    pub fn trial(&self) -> &TrialRevision {
        &self.trial
    }

    /// Only the explicitly committed run, or a sole version on reopen.
    /// The worker has already checked membership, input hashes and payload.
    pub fn advice_view(&self) -> Result<Option<&AdviceView>, HistoryError> {
        self.advice_view
            .as_ref()
            .map(|view| view.as_deref())
            .map_err(Clone::clone)
    }

    fn read_advice_view(&mut self, reader: &HistoryReader<'_>, selected: Option<&RunId>) {
        let versions = &self.trial.advice;
        let id = selected.or_else(|| versions.keys().next().filter(|_| versions.len() == 1));
        // A display-only failure must not change another operation's receipt.
        // Advice writes additionally require this exact read to succeed below.
        self.advice_view = id
            .map(|id| reader.read_advice(&self.trial, id).map(Arc::new))
            .transpose();
    }
}

pub struct DuplicatePrompt {
    operation: OperationId,
    request: Sha256,
    root: RootRef,
    matches: Vec<TrialId>,
}

impl DuplicatePrompt {
    pub fn matches(&self) -> &[TrialId] {
        &self.matches
    }
}

pub struct PersistReport {
    pub outcome: PersistOutcome,
    pub cleanup_warning: bool,
}

pub enum PersistOutcome {
    Committed(SavedTrial),
    /// A prior start receipt now points to an already finished run. Display only.
    AlreadyTerminal(SavedTrial),
    NeedsDuplicateConfirmation(DuplicatePrompt),
    CancelledBeforeCommit,
    Unconfirmed(HistoryError),
    Failed(HistoryError),
}

impl From<PersistOutcome> for PersistReport {
    fn from(outcome: PersistOutcome) -> Self {
        Self {
            outcome,
            cleanup_warning: false,
        }
    }
}

impl HistoryWorker {
    pub fn for_store(storage: &Storage) -> Result<Self, HistoryError> {
        Ok(Self {
            storage: storage.try_clone_for_history()?,
            next_write: None,
        })
    }

    pub fn observe_next_write(&mut self) -> WriteObservation {
        self.next_write
            .get_or_insert_with(|| WriteObservation(Arc::default()))
            .clone()
    }

    fn writer(&mut self) -> Result<HistoryWriter<'_>, HistoryError> {
        #[cfg(test)]
        return HistoryWriter::with_faults(
            &mut self.storage,
            &ProgressHistoryHead,
            quota_limit(),
            &TestFaults,
        );
        #[cfg(not(test))]
        HistoryWriter::new(&mut self.storage, &ProgressHistoryHead, quota_limit())
    }

    fn current(&self) -> Result<Option<RootRef>, HistoryError> {
        recovery::guard(&self.storage)?;
        ProgressHistoryHead.read_current(&self.storage)
    }

    pub fn freeze(&self, draft: SaveDraft) -> Result<SaveAttempt, HistoryError> {
        let SaveDraft {
            audio,
            metadata,
            goal,
        } = draft;
        let info = audio.info();
        let format = match audio.wire_format() {
            "wav" => AudioFormat::Wav,
            "mp3" => AudioFormat::Mp3,
            "aac" => AudioFormat::Aac,
            "amr" => AudioFormat::Amr,
            "3gp" => AudioFormat::ThreeGp,
            _ => return Err(error(HistoryErrorKind::InvalidDocument)),
        };
        related(info.byte_len == audio.bytes().len())?;
        let goal = match goal {
            Some(text) => Some(GoalSnapshot {
                version: hash_goal(&text)?,
                text,
            }),
            None => None,
        };
        let input = FrozenInput {
            audio: AudioSnapshot {
                original: BlobRef {
                    sha256: hash_bytes(audio.bytes())?,
                    bytes: audio.bytes().len() as u64,
                },
                format,
                rate: info.sample_rate,
                channels: info.channels,
                frames: info.frames,
                origin: metadata.origin,
                warnings: metadata.warnings,
            },
            reference: ReferenceSnapshot {
                sha256: hash_reference(&metadata.reference)?,
                text: metadata.reference,
                source: Some(metadata.source),
            },
            capture: metadata.capture,
            goal,
        };
        let (id, operation) = ids()?;
        // FrozenHistoryRequest validates the complete trial, including capture.version.
        let request = FrozenHistoryRequest::new(
            HistoryMutation::CreateTrial {
                id,
                created_at: recorded_now(),
                input,
                claim: metadata.claim,
                duplicate: None,
            },
            vec![Arc::from(audio.bytes())],
        )?;
        self.at_current(operation, request)
    }

    fn at_current(
        &self,
        operation: OperationId,
        request: FrozenHistoryRequest,
    ) -> Result<SaveAttempt, HistoryError> {
        Ok(SaveAttempt {
            directory: self.storage.dir.clone(),
            operation,
            base: self.current()?,
            request,
            recovered: false,
            review: None,
            confirm_only: AtomicBool::new(false),
        })
    }

    pub(crate) fn freeze_mutation(
        &self,
        mutation: HistoryMutation,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<SaveAttempt, HistoryError> {
        self.at_current(ids()?.1, FrozenHistoryRequest::new(mutation, payloads)?)
    }

    pub fn confirm_duplicate(
        &self,
        attempt: &SaveAttempt,
        prompt: &DuplicatePrompt,
        confirmed_at: RecordedAt,
    ) -> Result<SaveAttempt, HistoryError> {
        conflict(
            attempt.directory == self.storage.dir
                && attempt.operation == prompt.operation
                && attempt.request_hash() == &prompt.request
                && attempt.base() == Some(&prompt.root)
                && self.current()?.as_ref() == Some(&prompt.root)
                && recovery::read_intent(&self.storage, attempt.operation())?.is_none(),
        )?;
        let reader = HistoryReader::new(&self.storage);
        let (root, _) = verify_snapshot(&reader, &prompt.root)?;
        conflict(!root.receipts.contains_key(attempt.operation()))?;
        let mut mutation = attempt.request.mutation().clone();
        let (original, claim, duplicate) = match &mut mutation {
            HistoryMutation::CreateTrial {
                input,
                claim,
                duplicate,
                ..
            } => (input.audio.original.sha256.clone(), claim, duplicate),
            HistoryMutation::ConfirmPractice {
                target,
                claim,
                duplicate,
            } => {
                self.check_confirmation_idle(&prompt.root, attempt.request.mutation(), None)?;
                let trial = ReadSession::new(&reader).trial(&target.expected, &target.id)?;
                (trial.input.audio.original.sha256, claim, duplicate)
            }
            _ => return Err(error(HistoryErrorKind::Conflict)),
        };
        match mutation::plan(&reader, root, attempt.operation(), &attempt.request)? {
            mutation::PlanOutcome::Duplicate(ids) if ids == prompt.matches => {}
            _ => return Err(error(HistoryErrorKind::Conflict)),
        }
        conflict(duplicate.is_none() && !prompt.matches.is_empty())?;
        *duplicate = Some(DuplicateConfirmation {
            original,
            matches: prompt.matches.clone(),
            confirmed_at,
        });
        if let PracticeClaim::Practice {
            duplicate_confirmed,
            ..
        } = claim
        {
            *duplicate_confirmed = true;
        }
        let confirmed = self.freeze_mutation(
            mutation,
            attempt.request.payloads.values().cloned().collect(),
        )?;
        conflict(confirmed.base == attempt.base && confirmed.operation != attempt.operation)?;
        Ok(confirmed)
    }

    pub fn quota(&mut self) -> Result<QuotaLedger, HistoryError> {
        self.writer()?.quota()
    }

    /// Read-only preview for a fresh attempt. None requires duplicate
    /// confirmation first. No space is reserved until the writer runs.
    pub fn estimate(&self, attempt: &SaveAttempt) -> Result<Option<QuotaPlan>, HistoryError> {
        conflict(
            attempt.directory == self.storage.dir
                && !attempt.recovered
                && !attempt.confirm_only.load(Ordering::Acquire)
                && self.current()? == attempt.base
                && recovery::read_intent(&self.storage, attempt.operation())?.is_none(),
        )?;
        let inventory = recovery::inventory(&self.storage, quota_limit())?;
        let before = inventory.ledger;
        if before.retained_bytes > before.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        let reader = HistoryReader::new(&self.storage);
        let mut nodes = std::collections::BTreeSet::new();
        let root = if let Some(base) = attempt.base() {
            let (root, closure) = verify_snapshot(&reader, base)?;
            nodes.extend(closure.objects.into_iter().map(|object| object.sha256));
            nodes.remove(&base.as_blob().sha256);
            root
        } else {
            HistoryRoot {
                schema_version: 1,
                revision: 0,
                next_save_sequence: 1,
                trials: Default::default(),
                receipts: Default::default(),
            }
        };
        conflict(!root.receipts.contains_key(attempt.operation()))?;
        let plan = match mutation::plan(&reader, root, attempt.operation(), &attempt.request)? {
            mutation::PlanOutcome::Duplicate(_) => return Ok(None),
            mutation::PlanOutcome::Planned(plan) => plan,
        };
        let mut added_object_bytes = 0;
        for object in &plan.objects {
            let reference = &object.reference;
            nodes.insert(reference.sha256.clone());
            if let Some(existing) = inventory.objects.get(&reference.sha256) {
                related(existing == reference)?;
            } else {
                added_object_bytes = add(added_object_bytes, reference.bytes)?;
            }
        }
        if nodes.len() > HistoryLimits::v1().max_nodes {
            return Err(error(HistoryErrorKind::LimitExceeded));
        }
        let intent = RecoveryIntent {
            schema_version: 1,
            operation: attempt.operation.clone(),
            request: attempt.request_hash().clone(),
            mutation_json: attempt.request.mutation_json().to_owned(),
            base: attempt.base.clone(),
            planned_root: plan.root,
            planned_objects: plan
                .objects
                .into_iter()
                .map(|object| object.reference)
                .collect(),
        };
        let intent_bytes = intent.encode()?.len();
        let projected_bytes = add(
            add(before.retained_bytes, added_object_bytes)?,
            intent_bytes as u64,
        )?;
        if projected_bytes > before.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        conflict(self.current()? == attempt.base)?;
        Ok(Some(QuotaPlan {
            before,
            added_object_bytes,
            intent_delta_bytes: intent_bytes as i64,
            projected_bytes,
        }))
    }

    pub(crate) fn check_work_budget(
        &self,
        additional: u64,
        future_entries: usize,
    ) -> Result<(), HistoryError> {
        recovery::guard(&self.storage)?;
        let inventory = recovery::inventory(&self.storage, quota_limit())?;
        if inventory
            .entries
            .checked_add(future_entries)
            .is_none_or(|n| n > recovery::ENTRY_CAP)
        {
            return Err(error(HistoryErrorKind::LimitExceeded));
        }
        let retained = add(inventory.ledger.retained_bytes, additional)?;
        if retained > inventory.ledger.limit_bytes {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        drop(inventory);
        // Work is already included in retained. Only files under this subtree
        // count against the separate 64 MiB limit.
        let work = self.storage.dir.join("audio-history/work");
        let mut total = additional;
        let mut pending = Vec::new();
        if metadata(&work, true)?.is_some() {
            pending.push(work);
        }
        let mut entries = 0;
        while let Some(dir) = pending.pop() {
            metadata(&dir, true)?.ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
            for entry in fs::read_dir(dir).map_err(io_error)? {
                entries += 1;
                if entries > recovery::ENTRY_CAP {
                    return Err(error(HistoryErrorKind::LimitExceeded));
                }
                let entry = entry.map_err(io_error)?;
                let directory = entry.file_type().map_err(io_error)?.is_dir();
                let path = entry.path();
                let meta = metadata(&path, directory)?
                    .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
                if directory {
                    pending.push(path);
                } else {
                    total = add(total, meta.len())?;
                }
            }
        }
        if total > 64 * 1024 * 1024 {
            return Err(error(HistoryErrorKind::QuotaExceeded));
        }
        Ok(())
    }
}

// Publication and commit use different borrows of the same locked Storage.
enum Publication {
    Ready(PublishedHistory),
    Confirmed(CommittedHistory),
    Duplicate(DuplicatePrompt),
    Cancelled,
}

impl HistoryWorker {
    fn read_saved(
        &self,
        id: &TrialId,
        allow_trash: bool,
    ) -> Result<(SavedTrial, Vec<u8>), HistoryError> {
        let root = self
            .current()?
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        let reader = HistoryReader::new(&self.storage);
        let (document, _) = verify_snapshot(&reader, &root)?;
        let head = document
            .trials
            .get(id)
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        let target = TrialTarget {
            id: id.clone(),
            expected: head.document.clone(),
        };
        drop(document);
        let trial = ReadSession::new(&reader).trial(&target.expected, id)?;
        conflict(allow_trash || trial.trashed_at.is_none())?;
        let original = reader.read_original(&trial.input.audio.original)?;
        conflict(self.current()?.as_ref() == Some(&root))?;
        Ok((
            SavedTrial {
                directory: self.storage.dir.clone(),
                root,
                target,
                trial,
                advice_view: Ok(None),
            },
            original,
        ))
    }

    pub fn load_saved(&self, trial: &TrialId) -> Result<SavedTrial, HistoryError> {
        let (mut saved, _) = self.read_saved(trial, false)?;
        if saved.trial.advice.len() == 1 {
            saved.read_advice_view(&HistoryReader::new(&self.storage), None);
            conflict(self.current()?.as_ref() == Some(saved.root()))?;
        }
        Ok(saved)
    }

    pub(crate) fn read_saved_original(&self, saved: &SavedTrial) -> Result<Vec<u8>, HistoryError> {
        conflict(saved.directory == self.storage.dir)?;
        let (latest, original) = self.read_saved(saved.trial_id(), false)?;
        conflict(latest.target == saved.target && latest.trial.input == saved.trial.input)?;
        Ok(original)
    }

    pub fn recover_page(
        &mut self,
        after: Option<&OperationId>,
    ) -> Result<RecoveryView, HistoryError> {
        recovery::guard(&self.storage)?;
        Ok(self.writer()?.recover(after))
    }

    pub fn recovery_attempt(
        &mut self,
        operation: &OperationId,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<SaveAttempt, HistoryError> {
        let attempt = self.recovered_request(operation, payloads)?;
        let terminal = match attempt.request.mutation() {
            HistoryMutation::AddAnalysisRun { run, .. } => run.state != AnalysisRunState::Running,
            HistoryMutation::AddAdviceRun { run, .. }
            | HistoryMutation::CompleteAdviceRun { run, .. } => {
                run.state != AdviceRunState::Sending
            }
            _ => false,
        };
        if terminal {
            // Only a receipt lookup is permitted here. An unresolved terminal
            // requires the complete interruption plan and explicit selection.
            conflict(self.receipt(&attempt)?.is_some())?;
            attempt.confirm_only.store(true, Ordering::Release);
        }
        Ok(attempt)
    }

    fn recovered_request(
        &mut self,
        operation: &OperationId,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<SaveAttempt, HistoryError> {
        recovery::guard(&self.storage)?;
        let (intent, _) = recovery::read_intent(&self.storage, operation)?
            .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
        let request = self.writer()?.read_recovery_request(operation, payloads)?;
        conflict(
            intent.request == *request.request_hash()
                && intent.mutation_json == request.mutation_json(),
        )?;
        Ok(SaveAttempt {
            directory: self.storage.dir.clone(),
            operation: operation.clone(),
            base: intent.base,
            request,
            recovered: true,
            review: None,
            confirm_only: AtomicBool::new(false),
        })
    }

    fn receipt(&self, attempt: &SaveAttempt) -> Result<Option<CommittedHistory>, HistoryError> {
        conflict(self.storage.dir == attempt.directory)?;
        let Some(root) = self.current()? else {
            return Ok(None);
        };
        let reader = HistoryReader::new(&self.storage);
        let document: HistoryRoot = ReadSession::new(&reader).document(root.as_blob(), ROOT_CAP)?;
        let Some(receipt) = document.receipts.get(attempt.operation()) else {
            return Ok(None);
        };
        conflict(
            &receipt.request == attempt.request_hash()
                && receipt.affected.as_slice()
                    == std::slice::from_ref(attempt.request.mutation().affected()),
        )?;
        Ok(Some(CommittedHistory {
            current: root,
            operation: attempt.operation.clone(),
            receipt: receipt.clone(),
        }))
    }

    fn publish(
        &mut self,
        attempt: &SaveAttempt,
        cancel: &AtomicBool,
    ) -> Result<Publication, HistoryError> {
        let operation = attempt.operation();
        let request = &attempt.request;
        if let Some(review) = attempt
            .review
            .as_deref()
            .filter(|_| attempt.review_unissued())
        {
            self.writer()?
                .check_review(review)
                .map_err(|_| error(HistoryErrorKind::Conflict))?;
            if attempt.receipt_lookup() {
                let receipt = self
                    .receipt(attempt)?
                    .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
                conflict(Some(&receipt.current) == review.root.as_ref())?;
                return Ok(Publication::Confirmed(receipt));
            }
        }
        // Check before cancellation even if finish already removed the intent.
        // readback still has to verify the full closure at this exact root.
        if let Some(committed) = self.receipt(attempt)? {
            conflict(!attempt.review_unissued())?;
            return Ok(Publication::Confirmed(committed));
        }
        conflict(!attempt.confirm_only.load(Ordering::Acquire))?;
        if cancel.load(Ordering::Acquire) {
            return Ok(Publication::Cancelled);
        }
        let resume = recovery::read_intent(&self.storage, operation)?.is_some();
        conflict(!attempt.recovered || resume)?;
        match request.mutation() {
            HistoryMutation::CreateTrial {
                duplicate: Some(_), ..
            } => {
                // The original root also binds the revisions shown in the prompt.
                conflict(self.current()? == attempt.base)?;
            }
            HistoryMutation::ConfirmPractice { .. }
            | HistoryMutation::AddMatchEvidence {
                evidence: MatchEvidence::HumanConfirmed { .. },
                ..
            } => {
                let root = attempt
                    .base()
                    .ok_or_else(|| error(HistoryErrorKind::Conflict))?;
                self.check_confirmation_idle(root, request.mutation(), Some(attempt))?;
                if cancel.load(Ordering::Acquire) {
                    return Ok(Publication::Cancelled);
                }
            }
            _ => {}
        }
        let mut writer = self.writer()?;
        let prepared = if resume {
            writer.resume_checked(operation, request, attempt.review.as_deref())?
        } else {
            writer.prepare(operation.clone(), attempt.base(), request)?
        };
        match prepared {
            PrepareOutcome::AlreadyCommitted(committed) => Ok(Publication::Confirmed(committed)),
            PrepareOutcome::DuplicateConfirmationRequired(matches) => {
                conflict(!resume && !matches.is_empty())?;
                Ok(Publication::Duplicate(DuplicatePrompt {
                    operation: operation.clone(),
                    request: attempt.request_hash().clone(),
                    root: attempt
                        .base
                        .clone()
                        .ok_or_else(|| error(HistoryErrorKind::Conflict))?,
                    matches,
                }))
            }
            PrepareOutcome::Ready(prepared) => {
                if cancel.load(Ordering::Acquire) {
                    return Ok(Publication::Cancelled);
                }
                match writer.publish_checked(&prepared, attempt.review.as_deref())? {
                    PublishOutcome::Published(published) => Ok(Publication::Ready(published)),
                    PublishOutcome::AlreadyCommitted(committed) => {
                        Ok(Publication::Confirmed(committed))
                    }
                }
            }
        }
    }

    fn commit(
        &self,
        published: &PublishedHistory,
        cancel: &AtomicBool,
    ) -> Result<HistoryCommitOutcome, HistoryError> {
        #[cfg(test)]
        return self
            .storage
            .commit_history_test(published, Some(cancel), &TestFaults);
        #[cfg(not(test))]
        self.storage.commit_history(published, Some(cancel))
    }

    pub fn persist(&mut self, attempt: &SaveAttempt, cancel: &AtomicBool) -> PersistReport {
        self.persist_checked(attempt, cancel, None)
    }

    fn persist_checked(
        &mut self,
        attempt: &SaveAttempt,
        cancel: &AtomicBool,
        resolution: Option<&InterruptedResolution>,
    ) -> PersistReport {
        use PersistOutcome::*;
        if let Some(observation) = self.next_write.take() {
            let _ = observation.0.set(attempt.identity());
        }
        let committed = match self.publish(attempt, cancel) {
            Err(err)
                if !attempt.receipt_lookup() && attempt.confirm_only.load(Ordering::Acquire) =>
            {
                return Unconfirmed(err).into()
            }
            Err(err) => return Failed(err).into(),
            Ok(Publication::Cancelled) => return CancelledBeforeCommit.into(),
            Ok(Publication::Duplicate(prompt)) => return NeedsDuplicateConfirmation(prompt).into(),
            Ok(Publication::Confirmed(committed)) => committed,
            Ok(Publication::Ready(published)) => {
                if let Some(resolution) = resolution {
                    if let Err(err) = self.recheck(resolution, attempt, true) {
                        return Failed(err).into();
                    }
                }
                #[cfg(debug_assertions)]
                let after = {
                    use debug_worker::{event, Event::*};
                    match attempt.request.mutation() {
                        HistoryMutation::AddAnalysisRun { run, .. }
                            if run.state == AnalysisRunState::Running =>
                        {
                            if event(RunningBeforeCommit) {
                                return Failed(error(HistoryErrorKind::Io)).into();
                            }
                            Some(RunningAfterCommit)
                        }
                        HistoryMutation::AddAdviceRun { run, .. }
                            if run.state == AdviceRunState::Sending =>
                        {
                            None
                        }
                        HistoryMutation::AddAnalysisRun { .. }
                        | HistoryMutation::AddAdviceRun { .. }
                        | HistoryMutation::CompleteAdviceRun { .. } => {
                            if event(TerminalBeforeCommit) {
                                return Failed(error(HistoryErrorKind::Io)).into();
                            }
                            Some(TerminalAfterCommit)
                        }
                        _ => None,
                    }
                };
                let result = self.commit(&published, cancel);
                #[cfg(debug_assertions)]
                if matches!(result, Ok(HistoryCommitOutcome::Committed(_))) {
                    if let Some(event) = after {
                        debug_worker::event(event);
                    }
                }
                if matches!(result, Ok(HistoryCommitOutcome::CancelledBeforeCommit)) {
                    return CancelledBeforeCommit.into();
                }
                match self.writer().and_then(|w| w.confirm_committed(&published)) {
                    Ok(committed) => committed,
                    Err(err) if err.kind == HistoryErrorKind::Busy && result.is_err() => {
                        // The verified old pointer remains current.
                        return Failed(result.unwrap_err()).into();
                    }
                    Err(err) => {
                        attempt.confirm_only.store(true, Ordering::Release);
                        return Unconfirmed(err).into();
                    }
                }
            }
        };
        if attempt.receipt_lookup() {
            // Confirmation of an already committed row is strictly read-only,
            // including the retained intent used to display that row.
            return match self.readback(attempt, &committed) {
                Ok(outcome) => outcome.into(),
                Err(err) => Failed(err).into(),
            };
        }
        attempt.confirm_only.store(true, Ordering::Release);
        let outcome = match self.readback(attempt, &committed) {
            Ok(outcome) => outcome,
            Err(err) => return Unconfirmed(err).into(),
        };
        let cleanup_warning = matches!(&outcome, Committed(_))
            && self
                .writer()
                .and_then(|mut w| w.finish(&committed))
                .is_err();
        PersistReport {
            outcome,
            cleanup_warning,
        }
    }

    fn readback(
        &self,
        attempt: &SaveAttempt,
        committed: &CommittedHistory,
    ) -> Result<PersistOutcome, HistoryError> {
        #[cfg(test)]
        jobs_tests::worker_checkpoint(jobs_tests::WorkerPoint::BeforeReadback)?;
        #[cfg(test)]
        local_tests::worker_checkpoint(jobs_tests::WorkerPoint::BeforeReadback)?;
        #[cfg(test)]
        advice_tests::worker_checkpoint(jobs_tests::WorkerPoint::BeforeReadback)?;
        let mutation = attempt.request.mutation();
        related(
            committed.operation == attempt.operation
                && committed.receipt.request == *attempt.request_hash()
                && committed.receipt.affected.as_slice()
                    == std::slice::from_ref(mutation.affected()),
        )?;
        let allow_trash = matches!(
            mutation,
            HistoryMutation::SetTrash {
                trashed_at: Some(_),
                ..
            }
        );
        let (mut saved, _) = self.read_saved(mutation.affected(), allow_trash)?;
        conflict(saved.root == committed.current)?;
        let reader = HistoryReader::new(&self.storage);
        let selected = match mutation {
            HistoryMutation::CompleteAdviceRun { run, .. }
            | HistoryMutation::AddAdviceRun { run, .. } => Some(&run.id),
            _ => None,
        };
        saved.read_advice_view(&reader, selected);
        let already_terminal = match mutation {
            HistoryMutation::CreateTrial {
                input, created_at, ..
            } => {
                related(saved.trial.input == *input && saved.trial.created_at == *created_at)?;
                false
            }
            HistoryMutation::ConfirmPractice { target, claim, .. } => {
                let (previous, confirmed) =
                    history::confirmation_revisions(&reader, &saved.trial, target)?;
                related(
                    &saved.trial.claim == claim
                        && &confirmed.claim == claim
                        && previous.claim == PracticeClaim::Reference
                        && confirmed.match_evidence == previous.match_evidence,
                )?;
                false
            }
            HistoryMutation::AddMatchEvidence { target, evidence } => {
                let (previous, confirmed) =
                    history::confirmation_revisions(&reader, &saved.trial, target)?;
                related(
                    confirmed.match_evidence.split_last()
                        == Some((evidence, previous.match_evidence.as_slice()))
                        && confirmed.claim == previous.claim
                        && saved
                            .trial
                            .match_evidence
                            .starts_with(&confirmed.match_evidence),
                )?;
                false
            }
            HistoryMutation::AddAnalysisRun { run, .. } => {
                // read_analysis also validates membership and the result object.
                let actual = reader.read_analysis(saved.trial(), &run.id)?.run;
                if run.state == AnalysisRunState::Running
                    && actual.state != AnalysisRunState::Running
                {
                    // Compare every field that the Running -> terminal transition
                    // must preserve. A receipt by itself is not a run.
                    let start = AnalysisRun {
                        state: AnalysisRunState::Running,
                        ended_at: None,
                        result: None,
                        failure: None,
                        ..actual
                    };
                    related(&start == run)?;
                    true
                } else {
                    related(&actual == run)?;
                    false
                }
            }
            HistoryMutation::CompleteAdviceRun { run, .. } => {
                let view = saved
                    .advice_view()?
                    .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
                related(&view.run == run && view.result.is_some())?;
                let expected = advice_evidence(run)?;
                related(
                    saved
                        .trial()
                        .match_evidence
                        .iter()
                        .filter(|e| **e == expected)
                        .count()
                        == 1,
                )?;
                false
            }
            HistoryMutation::AddAdviceRun { run, .. } => {
                let actual = &saved
                    .advice_view()?
                    .ok_or_else(|| error(HistoryErrorKind::MissingObject))?
                    .run;
                if run.state == AdviceRunState::Sending && actual.state != AdviceRunState::Sending {
                    let start = AdviceRun {
                        state: AdviceRunState::Sending,
                        send: SendCertainty::NotSent,
                        ended_at: None,
                        result: None,
                        failure: None,
                        ..actual.clone()
                    };
                    related(&start == run)?;
                    true
                } else {
                    related(actual == run)?;
                    false
                }
            }
            _ => false,
        };
        conflict(self.current()?.as_ref() == Some(saved.root()))?;
        #[cfg(test)]
        jobs_tests::worker_checkpoint(jobs_tests::WorkerPoint::AfterReadback)?;
        #[cfg(test)]
        local_tests::worker_checkpoint(jobs_tests::WorkerPoint::AfterReadback)?;
        #[cfg(test)]
        advice_tests::worker_checkpoint(jobs_tests::WorkerPoint::AfterReadback)?;
        Ok(if already_terminal {
            PersistOutcome::AlreadyTerminal(saved)
        } else {
            PersistOutcome::Committed(saved)
        })
    }
}

/// A snapshot for display, never evidence that the host's owner has stopped.
/// The host excludes live work, pending adoption and restore until resolution
/// finishes. The worker independently rechecks the durable side of that decision.
pub struct InterruptedPlan {
    saved: SavedTrial,
    running: InterruptedRun,
    candidates: Vec<RecoveryCandidate>,
    // Keep a digest of each verified intent instead of retaining up to 512 KiB
    // of private mutation JSON per candidate. request binds its exact JSON.
    intents: std::collections::BTreeMap<OperationId, IntentObservation>,
    superseded: SupersededIntents,
}

#[derive(PartialEq, Eq)]
struct IntentObservation {
    digest: Sha256,
    run: Option<RunId>,
}

impl InterruptedPlan {
    pub fn kind(&self) -> OpenRunKind {
        match &self.running {
            InterruptedRun::Analysis(_) => OpenRunKind::Analysis,
            InterruptedRun::Advice(_) => OpenRunKind::Advice,
        }
    }

    pub fn candidates(&self) -> &[RecoveryCandidate] {
        &self.candidates
    }

    pub fn candidate_run(&self, operation: &OperationId) -> Option<&RunId> {
        self.intents.get(operation)?.run.as_ref()
    }
}

pub enum InterruptedChoice {
    Recover(OperationId),
    RecoverWithPayload(OperationId, Arc<[u8]>),
    KeepPending,
    ConfirmInterrupted,
}

pub struct InterruptedResolution {
    plan: InterruptedPlan,
    attempt: Option<SaveAttempt>,
    started: AtomicBool,
    stale_review: AtomicBool,
}

impl InterruptedResolution {
    pub fn operation(&self) -> Option<&OperationId> {
        self.attempt.as_ref().map(SaveAttempt::operation)
    }

    /// A stale confirmation is disposable only if this resolution never
    /// reached publication. A retry after any attempted write stays bound.
    pub fn requires_review(&self) -> bool {
        self.stale_review.load(Ordering::Acquire) && !self.started.load(Ordering::Acquire)
    }
}

impl HistoryWorker {
    pub fn inspect_interrupted(
        &mut self,
        trial: &TrialId,
        run: &RunId,
    ) -> Result<InterruptedPlan, HistoryError> {
        let saved = self.load_saved(trial)?;
        let running = InterruptedRun::read(&HistoryReader::new(&self.storage), saved.trial(), run)?;
        let mut plan = InterruptedPlan {
            saved,
            running,
            candidates: Vec::new(),
            intents: Default::default(),
            superseded: Default::default(),
        };
        let mut after = None;
        loop {
            recovery::guard(&self.storage)?;
            let page = self
                .writer()?
                .recover_page(after.as_ref(), Some(&mut plan.superseded));
            if let Some(err) = page.diagnostics.into_iter().next() {
                return Err(err);
            }
            for candidate in page.candidates {
                conflict(!matches!(
                    candidate.state,
                    RecoveryState::Conflict | RecoveryState::Damaged
                ))?;
                let (intent, bytes) = recovery::read_intent(&self.storage, &candidate.operation)?
                    .ok_or_else(|| error(HistoryErrorKind::MissingObject))?;
                conflict(
                    intent.operation == candidate.operation && intent.request == candidate.request,
                )?;
                // This remains available even for a missing external payload.
                // read_intent validates hash, schema and mutation; recover has
                // also checked the old plan and its applicability at this head.
                let mutation: HistoryMutation = serde_json::from_str(&intent.mutation_json)
                    .map_err(|_| error(HistoryErrorKind::InvalidDocument))?;
                if mutation.affected() != trial
                    || candidate.state == RecoveryState::AlreadyCommitted
                {
                    continue;
                }
                let (target, candidate_run) = match mutation {
                    HistoryMutation::AddAnalysisRun { target, run } => (target, Some(run.id)),
                    HistoryMutation::AddAdviceRun { target, run }
                    | HistoryMutation::CompleteAdviceRun { target, run } => (target, Some(run.id)),
                    HistoryMutation::ConfirmPractice { target, .. }
                    | HistoryMutation::AddReflection { target, .. }
                    | HistoryMutation::AddMatchEvidence { target, .. }
                    | HistoryMutation::SetTrash { target, .. } => (target, None),
                    HistoryMutation::CreateTrial { .. } => {
                        return Err(error(HistoryErrorKind::Conflict))
                    }
                };
                conflict(&target == plan.saved.target())?;
                let observation = IntentObservation {
                    digest: hash_bytes(&bytes)?,
                    run: candidate_run,
                };
                conflict(
                    plan.intents
                        .insert(candidate.operation.clone(), observation)
                        .is_none(),
                )?;
                plan.candidates.push(candidate);
            }
            conflict(self.current()?.as_ref() == Some(plan.saved.root()))?;
            after = page.next_after;
            if after.is_none() {
                return Ok(plan);
            }
        }
    }

    fn recover_terminal(
        &self,
        plan: &InterruptedPlan,
        operation: OperationId,
        payloads: Vec<Arc<[u8]>>,
    ) -> Result<SaveAttempt, HistoryError> {
        conflict(plan.candidate_run(&operation) == Some(plan.running.id()))?;
        let attempt = Self::for_store(&self.storage)?.recovered_request(&operation, payloads)?;
        conflict(
            plan.running
                .matches_terminal(plan.saved.target(), attempt.request.mutation()),
        )?;
        conflict(
            plan.candidates
                .iter()
                .any(|c| c.operation == operation && &c.request == attempt.request_hash()),
        )?;
        Ok(attempt)
    }

    pub fn confirm_interrupted(
        &self,
        plan: InterruptedPlan,
        choice: InterruptedChoice,
        ended_at: RecordedAt,
    ) -> Result<InterruptedResolution, HistoryError> {
        conflict(plan.saved.directory == self.storage.dir)?;
        let attempt = match choice {
            InterruptedChoice::KeepPending => None,
            InterruptedChoice::Recover(operation) => {
                Some(self.recover_terminal(&plan, operation, vec![])?)
            }
            InterruptedChoice::RecoverWithPayload(operation, payload) => {
                Some(self.recover_terminal(&plan, operation, vec![payload])?)
            }
            InterruptedChoice::ConfirmInterrupted => {
                let attempt = self.freeze_mutation(
                    plan.running.interrupt(plan.saved.target.clone(), ended_at),
                    vec![],
                )?;
                conflict(!plan.intents.contains_key(attempt.operation()))?;
                Some(attempt)
            }
        };
        Ok(InterruptedResolution {
            plan,
            attempt,
            started: AtomicBool::new(false),
            stale_review: AtomicBool::new(false),
        })
    }

    fn recheck(
        &mut self,
        resolution: &InterruptedResolution,
        attempt: &SaveAttempt,
        published: bool,
    ) -> Result<(), HistoryError> {
        let old = &resolution.plan;
        let current = self.inspect_interrupted(old.saved.trial_id(), old.running.id())?;
        conflict(
            current.saved.root == old.saved.root
                && current.saved.target == old.saved.target
                && current.running == old.running
                && current.superseded == old.superseded,
        )?;
        let own = attempt.operation();
        if !published && !resolution.started.load(Ordering::Acquire) {
            return conflict(
                current.candidates == old.candidates && current.intents == old.intents,
            );
        }

        // A failed publish can have written this exact intent and a subset of
        // its objects. Only this operation may progress on a save-only retry.
        let own_candidate = current.candidates.iter().find(|c| &c.operation == own);
        if let Some(candidate) = own_candidate {
            conflict(
                &candidate.request == attempt.request_hash()
                    && current.candidate_run(own) == Some(old.running.id())
                    && (!published || candidate.state == RecoveryState::PublishedUncommitted),
            )?;
            if let Some(previous) = old.candidates.iter().find(|c| &c.operation == own) {
                conflict(
                    candidate
                        .missing
                        .iter()
                        .all(|r| previous.missing.contains(r)),
                )?;
            }
        } else {
            conflict(!published && !attempt.recovered)?;
        }
        let mut others = old.candidates.iter().filter(|c| &c.operation != own);
        for candidate in current.candidates.iter().filter(|c| &c.operation != own) {
            conflict(
                others.next() == Some(candidate)
                    && current.intents.get(&candidate.operation)
                        == old.intents.get(&candidate.operation),
            )?;
        }
        conflict(others.next().is_none())
    }

    pub fn resolve_interrupted(
        &mut self,
        trial: &TrialId,
        run: &RunId,
        resolution: &InterruptedResolution,
        cancel: &AtomicBool,
    ) -> PersistReport {
        resolution.stale_review.store(false, Ordering::Release);
        let plan = &resolution.plan;
        if plan.saved.trial_id() != trial
            || plan.running.id() != run
            || plan.saved.directory != self.storage.dir
        {
            return PersistOutcome::Failed(error(HistoryErrorKind::Conflict)).into();
        }
        let Some(attempt) = &resolution.attempt else {
            return PersistOutcome::CancelledBeforeCommit.into();
        };
        let check = (|| {
            #[cfg(test)]
            jobs_tests::worker_checkpoint(jobs_tests::WorkerPoint::BeforeResolutionRecheck)?;
            #[cfg(test)]
            advice_tests::worker_checkpoint(jobs_tests::WorkerPoint::BeforeResolutionRecheck)?;
            if !attempt.confirm_only.load(Ordering::Acquire) && self.receipt(attempt)?.is_none() {
                if let Err(e) = self.recheck(resolution, attempt, false) {
                    if e.kind == HistoryErrorKind::Conflict
                        && !resolution.started.load(Ordering::Acquire)
                    {
                        resolution.stale_review.store(true, Ordering::Release);
                    }
                    return Err(e);
                }
                resolution.started.store(true, Ordering::Release);
            }
            Ok(())
        })();
        if let Err(err) = check {
            return PersistOutcome::Failed(err).into();
        }
        self.persist_checked(attempt, cancel, Some(resolution))
    }
}
